import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { fileURLToPath } from "node:url";
import { type Client, createClient } from "@libsql/client";
import {
  hashPassword,
  hashVerifiedPasswordForUpgrade,
  verifyPassword,
} from "@/lib/auth/password";
import { runDatabaseMigrations } from "@/lib/db-migrations";
import { initDatabaseSchema, isDatabaseSchemaReady } from "@/lib/db-schema";
import {
  DEFAULT_ROLE_PERMISSIONS,
  SUPERADMIN_ONLY_PERMISSIONS,
} from "@/lib/rbac/catalog";

let client: Client;

beforeAll(async () => {
  client = createClient({ url: "file::memory:" });
  await client.execute(`
    CREATE TABLE master_operator (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      kode_operator TEXT UNIQUE NOT NULL,
      nama_operator TEXT NOT NULL,
      username TEXT UNIQUE NOT NULL,
      password_hash TEXT NOT NULL,
      role TEXT NOT NULL CHECK(role IN ('Admin', 'Operator', 'Scanner')),
      status TEXT DEFAULT 'Aktif'
    );
  `);
  await client.execute(`
    CREATE TABLE setting_gex_system (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );
  `);
  await client.execute(`
    INSERT INTO master_operator (
      kode_operator, nama_operator, username, password_hash, role, status
    ) VALUES ('OP001', 'Admin Lama', 'admin', 'legacy-password', 'Admin', 'Aktif');
  `);
});

afterAll(() => client.close());

describe("dynamic RBAC migration", () => {
  test("mendeteksi skema siap agar request berikutnya melewati migrasi", async () => {
    await initDatabaseSchema(client);
    expect(await isDatabaseSchemaReady(client)).toBe(true);
    await initDatabaseSchema(client);
  });

  test("migrasi idempotent dan mempertahankan operator lama", async () => {
    await runDatabaseMigrations(client);
    await runDatabaseMigrations(client);

    const roles = await client.execute(
      "SELECT role_key FROM app_role ORDER BY role_key;",
    );
    expect(roles.rows.map((row) => String(row.role_key))).toEqual([
      "admin",
      "atasan",
      "driver",
      "hrd",
      "operator",
      "scanner",
      "superadmin",
    ]);

    const operator = await client.execute(`
      SELECT m.kode_operator, r.role_key
      FROM master_operator m
      JOIN app_role r ON r.id = m.role_id
      WHERE m.kode_operator = 'OP001';
    `);
    expect(operator.rows[0]).toMatchObject({
      kode_operator: "OP001",
      role_key: "admin",
    });

    const permissionCount = await client.execute(`
      SELECT COUNT(*) AS total
      FROM role_permission rp
      JOIN app_role r ON r.id = rp.role_id
      WHERE r.role_key = 'scanner' AND rp.is_allowed = 1;
    `);
    expect(Number(permissionCount.rows[0]?.total)).toBe(3);

    const migrations = await client.execute(
      "SELECT version FROM schema_migration ORDER BY version;",
    );
    expect(migrations.rows.map((row) => Number(row.version))).toEqual([
      1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,
      22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39,
      40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50,
    ]);

    const componentCols = await client.execute(
      "PRAGMA table_info(payroll_components);",
    );
    expect(componentCols.rows.map((row) => String(row.name))).toContain(
      "basis_persen",
    );
    const employeeCols = await client.execute(
      "PRAGMA table_info(master_data);",
    );
    expect(employeeCols.rows.map((row) => String(row.name))).toContain(
      "created_at",
    );

    const sessionColumns = await client.execute(
      "PRAGMA table_info(app_session);",
    );
    expect(sessionColumns.rows.map((row) => String(row.name))).toEqual(
      expect.arrayContaining([
        "session_id",
        "token_hash",
        "operator_id",
        "expires_at",
        "revoked_at",
      ]),
    );
  });

  test("permission khusus Superadmin tidak masuk default role lain", () => {
    for (const permissions of Object.values(DEFAULT_ROLE_PERMISSIONS)) {
      expect(
        permissions.some((permission) =>
          SUPERADMIN_ONLY_PERMISSIONS.has(permission),
        ),
      ).toBe(false);
    }
  });
});

// Temuan T-31: Rust menyaring daftar yang sama saat izin role disimpan.
describe("izin khusus Superadmin", () => {
  test("daftar Rust sama dengan catalog.ts", async () => {
    const berkas = Bun.file(
      fileURLToPath(
        new URL("../../../src-tauri/src/desktop/turso.rs", import.meta.url),
      ),
    );
    // Salinan Mobile tidak membawa `turso.rs` desktop.
    if (!(await berkas.exists())) return;
    const blok =
      (await berkas.text()).match(
        /pub const SUPERADMIN_ONLY_PERMISSIONS: &\[&str\] = &\[([^\]]*)\]/,
      )?.[1] ?? "";
    const rust = [...blok.matchAll(/"([^"]+)"/g)].map((m) => m[1]).sort();
    expect(rust).toEqual([...SUPERADMIN_ONLY_PERMISSIONS].sort());
  });
});

describe("password hashing", () => {
  test("memverifikasi PBKDF2 dan menolak teks polos tersimpan", async () => {
    const password = "PasswordAman2026";
    const stored = await hashPassword(password);

    expect(await verifyPassword(password, stored)).toEqual({
      valid: true,
      needsUpgrade: false,
    });
    expect((await verifyPassword("PasswordSalah1", stored)).valid).toBe(false);
    // Temuan T-23, vektor sama dengan `password_teks_polos_tersimpan_ditolak`.
    for (const [masukan, tersimpan] of [
      ["plaintext123", "plaintext123"],
      ["plaintext123", "different"],
      ["", ""],
    ]) {
      expect(await verifyPassword(masukan, tersimpan)).toEqual({
        valid: false,
        needsUpgrade: false,
      });
    }
    const upgraded = await hashVerifiedPasswordForUpgrade("legacy-password");
    expect(await verifyPassword("legacy-password", upgraded)).toEqual({
      valid: true,
      needsUpgrade: false,
    });
  }, 45000);
});

describe("provisioning silang Web dan Desktop/Mobile", () => {
  test("migrasi menambal kolom yang hanya dibuat jalur Rust", async () => {
    // Database yang lahir dari jalur Web versi lama: tabel tarif tanpa
    // `created_at`, padahal seed dan bootstrap dari Desktop/Mobile memakainya.
    const legacyClient = createClient({ url: "file::memory:" });
    try {
      await legacyClient.execute(`
        CREATE TABLE tax_rules (
          id TEXT PRIMARY KEY,
          category TEXT NOT NULL,
          bracket_min INTEGER NOT NULL,
          bracket_max INTEGER,
          rate_percentage REAL NOT NULL,
          effective_date TEXT NOT NULL
        );
      `);
      await initDatabaseSchema(legacyClient);

      const info = await legacyClient.execute("PRAGMA table_info(tax_rules);");
      const columns = info.rows.map((row) => String(row.name));
      expect(columns).toContain("created_at");
    } finally {
      legacyClient.close();
    }
  }, 20000);

  test("semua ALTER ADD COLUMN memakai default konstan", async () => {
    // SQLite menolak `ADD COLUMN ... DEFAULT (datetime('now'))`; hanya
    // `CREATE TABLE` yang boleh memakai default non-konstan. Aturan ini pernah
    // membuat seluruh migrasi Web gagal di tengah jalan.
    const source = await Bun.file(
      fileURLToPath(new URL("../db-migrations.ts", import.meta.url)),
    ).text();
    const offenders = [
      ...source.matchAll(/ADD COLUMN[^"']*DEFAULT\s*\(([^)]*)\)/gi),
    ].map((match) => match[0]);
    expect(offenders).toEqual([]);
  });
});

describe("production schema initialization", () => {
  test("tidak membuat operator default legacy", async () => {
    const productionClient = createClient({ url: "file::memory:" });
    try {
      await initDatabaseSchema(productionClient);
      const operators = await productionClient.execute(
        "SELECT COUNT(*) AS total FROM master_operator;",
      );
      expect(Number(operators.rows[0]?.total)).toBe(0);
    } finally {
      productionClient.close();
    }
  });
});
