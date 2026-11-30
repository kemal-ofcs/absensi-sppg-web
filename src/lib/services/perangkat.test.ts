import { afterAll, beforeAll, describe, expect, mock, test } from "bun:test";
import { type Client, createClient } from "@libsql/client";

mock.module("server-only", () => ({}));

const { initDatabaseSchema } = await import("@/lib/db-schema");
const { runDatabaseMigrations } = await import("@/lib/db-migrations");
const { cabutPerangkat, daftarPerangkat, pulihkanPerangkat } = await import(
  "./perangkat"
);

const client: Client = createClient({ url: "file::memory:" });

beforeAll(async () => {
  await initDatabaseSchema(client);
  await runDatabaseMigrations(client);
  // Bentuk baris yang ditulis `SQL_LAPOR` di `perangkat.rs`.
  for (const [kode, nama, terlihat] of [
    ["WIN-AAA", "LAB-01", "2026-11-29 08:00:00"],
    ["AND-BBB", "HP Bendahara", "2026-11-29 09:00:00"],
  ]) {
    await client.execute({
      sql: "INSERT INTO perangkat_terdaftar (kode_perangkat, nama, platform, operator_terakhir, terakhir_terlihat, created_at) VALUES (?, ?, 'windows', 'admin', ?, ?);",
      args: [kode, nama, terlihat, terlihat],
    });
  }
});

afterAll(() => client.close());

describe("daftar perangkat", () => {
  test("cabut, cabut ulang tidak menimpa, lalu pulihkan", async () => {
    const awal = await daftarPerangkat(client);
    expect(awal.map((p) => p.kode_perangkat)).toEqual(["AND-BBB", "WIN-AAA"]);
    expect(awal.every((p) => p.dicabut_pada === null && !p.perangkat_ini)).toBe(
      true,
    );

    await cabutPerangkat(client, "superadmin", "AND-BBB", "HP hilang");
    await cabutPerangkat(client, "lain", "AND-BBB", "alasan kedua");
    const dicabut = await daftarPerangkat(client);
    // Yang dicabut turun ke bawah; pencabut dan alasan pertama bertahan.
    expect(dicabut.map((p) => p.kode_perangkat)).toEqual([
      "WIN-AAA",
      "AND-BBB",
    ]);
    const hp = dicabut[1];
    expect(hp?.dicabut_oleh).toBe("superadmin");
    expect(hp?.alasan_cabut).toBe("HP hilang");
    expect(hp?.dicabut_pada).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/);

    await pulihkanPerangkat(client, "AND-BBB");
    const pulih = (await daftarPerangkat(client)).find(
      (p) => p.kode_perangkat === "AND-BBB",
    );
    expect([
      pulih?.dicabut_pada,
      pulih?.dicabut_oleh,
      pulih?.alasan_cabut,
    ]).toEqual([null, null, null]);
  });
});
