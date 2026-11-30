/**
 * Daftar perangkat dan sakelar cabut (audit keamanan Fase 1b, temuan T-18).
 *
 * Kembar `src-tauri/src/desktop/perangkat.rs`: batas alasan, pesan, dan ketiga
 * SQL di bawah dieja sama persis dan diperiksa harfiah oleh
 * `perangkat.test.ts`. Pelaporan perangkat (`SQL_LAPOR`) hanya ada di Rust:
 * Web bukan perangkat.
 */
import { z } from "zod";

export const ALASAN_CABUT_MIN = 3;
export const ALASAN_CABUT_MAKS = 200;
export const PESAN_ALASAN_CABUT =
  "Alasan pencabutan wajib diisi, 3–200 karakter.";

export const SQL_DAFTAR_PERANGKAT =
  "SELECT kode_perangkat, nama, platform, operator_terakhir, terakhir_terlihat, dicabut_pada, dicabut_oleh, alasan_cabut FROM perangkat_terdaftar ORDER BY (dicabut_pada IS NOT NULL), terakhir_terlihat DESC LIMIT 500;";
export const SQL_CABUT_PERANGKAT =
  "UPDATE perangkat_terdaftar SET dicabut_pada = datetime('now', '+7 hours'), dicabut_oleh = ?, alasan_cabut = ? WHERE kode_perangkat = ? AND dicabut_pada IS NULL;";
export const SQL_PULIHKAN_PERANGKAT =
  "UPDATE perangkat_terdaftar SET dicabut_pada = NULL, dicabut_oleh = NULL, alasan_cabut = NULL WHERE kode_perangkat = ?;";

const kodePerangkat = z
  .string()
  .trim()
  .min(1, "Kode perangkat tidak valid.")
  .max(128, "Kode perangkat tidak valid.");

export const alasanCabutSchema = z
  .string()
  .trim()
  .min(ALASAN_CABUT_MIN, PESAN_ALASAN_CABUT)
  .max(ALASAN_CABUT_MAKS, PESAN_ALASAN_CABUT);

export const aksiPerangkatSchema = z.discriminatedUnion("aksi", [
  z
    .object({
      aksi: z.literal("cabut"),
      kodePerangkat,
      alasan: alasanCabutSchema,
    })
    .strict(),
  z.object({ aksi: z.literal("pulihkan"), kodePerangkat }).strict(),
]);

export interface PerangkatTerdaftar {
  kode_perangkat: string;
  nama: string;
  platform: string;
  operator_terakhir: string | null;
  /** WIB, `YYYY-MM-DD HH:MM:SS`. */
  terakhir_terlihat: string;
  dicabut_pada: string | null;
  dicabut_oleh: string | null;
  alasan_cabut: string | null;
  /** Hanya Desktop/Mobile: baris ini perangkat yang sedang dipakai. */
  perangkat_ini: boolean;
}
