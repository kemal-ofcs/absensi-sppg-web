import "server-only";

import type { Client } from "@libsql/client";
import type { OperatorUser } from "@/lib/auth/operator-user";
import { AuthorizationError } from "@/lib/auth/permission-assertion";
import { pembatalDitolak } from "@/lib/validations/pemisahan-tugas";

/**
 * Tolak pembatalan oleh pencatatnya sendiri (T-39). `sqlPencatat` salah satu
 * konstanta `PENCATAT_*_SQL`. Catatan yang tidak ada dibiarkan lolos: fungsi
 * pembatalannya sendiri yang melaporkan "tidak ditemukan". Padanan
 * `pemisahan_tugas::tolak_batal_sendiri` di Rust.
 */
export async function tolakBatalSendiri(
  client: Client,
  actor: OperatorUser,
  sqlPencatat: string,
  id: string,
) {
  const hasil = await client.execute({ sql: sqlPencatat, args: [id] });
  const pencatat = hasil.rows[0]?.pencatat;
  if (pencatat === undefined || pencatat === null) return;
  const pesan = pembatalDitolak({
    pembatal: actor.username,
    pencatat: String(pencatat),
    superadmin: actor.isSuperadmin,
  });
  if (pesan) throw new AuthorizationError(pesan, 403);
}
