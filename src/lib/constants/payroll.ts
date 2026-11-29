/**
 * Konstanta skema gaji, dipakai bersama UI, gateway, dan route Web.
 *
 * Cerminan `SALARY_TYPE_*` dan `DAILY_RATE_MIN/MAX` di payroll/models.rs —
 * kedua sisi WAJIB sama, karena keduanya memvalidasi baris yang akan ditolak
 * CHECK constraint cloud bila lolos.
 */
export const SALARY_TYPES = ["HOURLY", "FLAT_DAILY"] as const;
export type SalaryType = (typeof SALARY_TYPES)[number];

export const BASIS_PERSEN_OPTIONS = ["BASIC", "GROSS"] as const;
export type BasisPersen = (typeof BASIS_PERSEN_OPTIONS)[number];

export const PTKP_STATUSES = [
  "TK/0",
  "TK/1",
  "TK/2",
  "TK/3",
  "K/0",
  "K/1",
  "K/2",
  "K/3",
] as const;
export type PtkpStatus = (typeof PTKP_STATUSES)[number];

/** Batas atas menangkap salah ketik satu nol. */
export const DAILY_RATE_MIN = 1_000;
export const DAILY_RATE_MAX = 10_000_000;

/**
 * Kontrol empat mata: pembuat batch tidak boleh menyetujui batch buatannya
 * sendiri (`REVIEWED` -> `APPROVED`). Cerminan `can_approve_payroll_run` di
 * `payroll/models.rs`.
 */
export function canApprovePayrollRun(
  createdBy: string | null | undefined,
  approverUsername: string | null | undefined,
): boolean {
  const creator = (createdBy ?? "").trim();
  const approver = (approverUsername ?? "").trim();
  if (!creator) return true;
  return creator.toLowerCase() !== approver.toLowerCase();
}

const TAX_CATEGORY_LABELS: Record<string, string> = {
  PASAL_17: "Pasal 17",
  TER_A: "TER A",
  TER_B: "TER B",
  TER_C: "TER C",
};

/** Label tampilan kategori pajak tanpa simbol underscore mentah. */
export function labelTaxCategory(category: string): string {
  const key = category.trim().toUpperCase();
  return TAX_CATEGORY_LABELS[key] ?? category.replaceAll("_", " ");
}
