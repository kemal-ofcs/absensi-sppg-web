import type { Client } from "@libsql/client";
import { hashSessionToken } from "@/lib/auth/session-token";

interface Batas {
  maks: number;
  jendelaMs: number;
  blokirMs: number;
}

const MENIT = 60 * 1_000;

/** Satu akun dari satu alamat: tebakan beruntun dari satu tempat. */
const BATAS_IDENTITAS: Batas = {
  maks: 5,
  jendelaMs: 5 * MENIT,
  blokirMs: 2 * MENIT,
};
/**
 * Satu alamat ke akun mana pun. Hanya kegagalan yang menumpuk: login sukses
 * mengembalikan satu jatah, tidak menghapus semuanya (temuan T-25). Lebih
 * longgar dari batas identitas karena satu WiFi kantor berbagi satu alamat.
 */
const BATAS_IP: Batas = { maks: 10, jendelaMs: 5 * MENIT, blokirMs: 2 * MENIT };
/**
 * Satu akun dari alamat mana pun: tebakan yang disebar ke banyak alamat
 * (temuan T-25). Konsekuensinya, orang luar bisa memicu blokir 15 menit untuk
 * akun tertentu; itu harga yang diterima pemilik.
 */
const BATAS_AKUN: Batas = {
  maks: 20,
  jendelaMs: 15 * MENIT,
  blokirMs: 15 * MENIT,
};

async function createRateKeys(clientAddress: string, identifier: string) {
  const akun = identifier.toLowerCase();
  const [ip, identitas, lintasIp] = await Promise.all([
    hashSessionToken(`ip:${clientAddress}`),
    hashSessionToken(`identity:${clientAddress}:${akun}`),
    hashSessionToken(`account:${akun}`),
  ]);
  return { ip, identitas, lintasIp };
}

async function rateKeys(clientAddress: string, identifier: string) {
  const keys = await createRateKeys(clientAddress, identifier);
  return [
    { key: keys.ip, batas: BATAS_IP },
    { key: keys.identitas, batas: BATAS_IDENTITAS },
    { key: keys.lintasIp, batas: BATAS_AKUN },
  ];
}

export async function checkLoginRateLimit(
  client: Client,
  clientAddress: string,
  identifier: string,
  now = new Date(),
) {
  const keys = (await rateKeys(clientAddress, identifier)).map(
    ({ key }) => key,
  );
  const placeholders = keys.map(() => "?").join(", ");
  const result = await client.execute({
    sql: `
      SELECT blocked_until FROM auth_login_rate_limit
      WHERE rate_key IN (${placeholders}) AND blocked_until > ?
      ORDER BY blocked_until DESC LIMIT 1;
    `,
    args: [...keys, now.toISOString()],
  });
  const blockedUntil = result.rows[0]?.blocked_until;
  if (!blockedUntil) return { allowed: true as const, retryAfterSeconds: 0 };
  return {
    allowed: false as const,
    retryAfterSeconds: Math.max(
      1,
      Math.ceil(
        (new Date(String(blockedUntil)).getTime() - now.getTime()) / 1_000,
      ),
    ),
  };
}

export async function recordLoginFailure(
  client: Client,
  clientAddress: string,
  identifier: string,
  now = new Date(),
) {
  await consumeLoginAttempt(client, clientAddress, identifier, now);
}

export async function consumeLoginAttempt(
  client: Client,
  clientAddress: string,
  identifier: string,
  now = new Date(),
) {
  const keys = await rateKeys(clientAddress, identifier);
  const nowIso = now.toISOString();
  const results = await client.batch(
    keys.map(({ key, batas }) => {
      const cutoffIso = new Date(now.getTime() - batas.jendelaMs).toISOString();
      const blockedUntil = new Date(
        now.getTime() + batas.blokirMs,
      ).toISOString();
      return {
        sql: `
        INSERT INTO auth_login_rate_limit (
          rate_key, attempt_count, window_started_at, blocked_until, updated_at
        ) VALUES (?, 1, ?, NULL, ?)
        ON CONFLICT(rate_key) DO UPDATE SET
          attempt_count = CASE
            WHEN blocked_until > ? THEN attempt_count + 1
            WHEN window_started_at > ? THEN attempt_count + 1 ELSE 1
          END,
          window_started_at = CASE
            WHEN blocked_until > ? THEN window_started_at
            WHEN window_started_at > ? THEN window_started_at ELSE ?
          END,
          blocked_until = CASE
            WHEN blocked_until > ? THEN blocked_until
            WHEN (
              CASE WHEN window_started_at > ? THEN attempt_count + 1 ELSE 1 END
            ) >= ? THEN ? ELSE NULL
          END,
          updated_at = ?
        RETURNING attempt_count, blocked_until;
      `,
        args: [
          key,
          nowIso,
          nowIso,
          nowIso,
          cutoffIso,
          nowIso,
          cutoffIso,
          nowIso,
          nowIso,
          cutoffIso,
          batas.maks,
          blockedUntil,
          nowIso,
        ],
      };
    }),
    "write",
  );
  const denied = results.some(
    (result, index) =>
      Number(result.rows[0]?.attempt_count ?? 0) >
      (keys[index]?.batas.maks ?? 0),
  );
  if (!denied) {
    return { allowed: true as const, retryAfterSeconds: 0 };
  }
  const latestBlock = Math.max(
    ...results.map((result) =>
      new Date(String(result.rows[0]?.blocked_until ?? nowIso)).getTime(),
    ),
  );
  return {
    allowed: false as const,
    retryAfterSeconds: Math.max(
      1,
      Math.ceil((latestBlock - now.getTime()) / 1_000),
    ),
  };
}

/**
 * Dipanggil setelah percobaan berhasil. Penghitung akun dihapus; penghitung
 * alamat hanya dikembalikan satu jatah (percobaan yang baru saja direservasi),
 * supaya login sukses tidak menghapus jejak tebakan gagal ke akun lain dari
 * alamat yang sama (temuan T-25).
 */
export async function clearLoginFailures(
  client: Client,
  clientAddress: string,
  identifier: string,
) {
  const keys = await createRateKeys(clientAddress, identifier);
  await client.batch(
    [
      {
        sql: "DELETE FROM auth_login_rate_limit WHERE rate_key IN (?, ?);",
        args: [keys.identitas, keys.lintasIp],
      },
      {
        sql: "UPDATE auth_login_rate_limit SET attempt_count = MAX(attempt_count - 1, 0) WHERE rate_key = ?;",
        args: [keys.ip],
      },
    ],
    "write",
  );
}
