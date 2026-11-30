import "server-only";

import type { Client } from "@libsql/client";
import {
  type PerangkatTerdaftar,
  SQL_CABUT_PERANGKAT,
  SQL_DAFTAR_PERANGKAT,
  SQL_PULIHKAN_PERANGKAT,
} from "@/lib/validations/perangkat";

const teks = (nilai: unknown) =>
  nilai === null || nilai === undefined ? null : String(nilai);

/** Daftar perangkat. Web bukan perangkat, jadi `perangkat_ini` selalu false. */
export async function daftarPerangkat(
  client: Client,
): Promise<PerangkatTerdaftar[]> {
  const hasil = await client.execute(SQL_DAFTAR_PERANGKAT);
  return hasil.rows.map((baris) => ({
    kode_perangkat: String(baris.kode_perangkat),
    nama: String(baris.nama ?? ""),
    platform: String(baris.platform ?? ""),
    operator_terakhir: teks(baris.operator_terakhir),
    terakhir_terlihat: String(baris.terakhir_terlihat ?? ""),
    dicabut_pada: teks(baris.dicabut_pada),
    dicabut_oleh: teks(baris.dicabut_oleh),
    alasan_cabut: teks(baris.alasan_cabut),
    perangkat_ini: false,
  }));
}

export async function cabutPerangkat(
  client: Client,
  oleh: string,
  kodePerangkat: string,
  alasan: string,
) {
  await client.execute({
    sql: SQL_CABUT_PERANGKAT,
    args: [oleh, alasan, kodePerangkat],
  });
}

export async function pulihkanPerangkat(client: Client, kodePerangkat: string) {
  await client.execute({ sql: SQL_PULIHKAN_PERANGKAT, args: [kodePerangkat] });
}
