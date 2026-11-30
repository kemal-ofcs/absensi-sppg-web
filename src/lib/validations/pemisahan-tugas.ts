/**
 * Pencatat tidak boleh membatalkan catatannya sendiri, kecuali Superadmin (T-39).
 * Kembar `pemisahan_tugas.rs`; vektor dan SQL diperiksa `pemisahan-tugas.test.ts`.
 */

export const PESAN_BATAL_SENDIRI =
  "Catatan yang kamu buat sendiri harus dibatalkan orang lain yang berwenang.";

/** Pencatat tiap jenis catatan yang bisa dibatalkan. Argumen: id catatan. */
export const PENCATAT_BAYAR_CICILAN_SQL =
  "SELECT dicatat_oleh AS pencatat FROM keu_cicilan_bayar WHERE id_bayar = ? LIMIT 1;";
export const PENCATAT_MUTASI_INVENTARIS_SQL =
  "SELECT dicatat_oleh AS pencatat FROM inventory_mutasi WHERE id_mutasi = ? LIMIT 1;";
export const PENCATAT_BAYAR_UPAH_SQL =
  "SELECT dicatat_oleh AS pencatat FROM drv_upah_bayar WHERE id_bayar = ? LIMIT 1;";
export const PENCATAT_BAYAR_REIMBURSE_SQL =
  "SELECT dicatat_oleh AS pencatat FROM hr_reimburse_bayar WHERE id_bayar = ? LIMIT 1;";

/** Banding nama pengguna tanpa huruf besar dan spasi tepi. */
export function pembatalDitolak(input: {
  pembatal: string;
  pencatat: string;
  superadmin: boolean;
}): string | null {
  if (input.superadmin) return null;
  const pencatat = input.pencatat.trim().toLowerCase();
  if (!pencatat) return null;
  return input.pembatal.trim().toLowerCase() === pencatat
    ? PESAN_BATAL_SENDIRI
    : null;
}
