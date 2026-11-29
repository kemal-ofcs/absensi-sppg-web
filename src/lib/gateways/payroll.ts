"use client";

import { requestWebApi } from "@/lib/client/api-client";
import type { BasisPersen, SalaryType } from "@/lib/constants/payroll";
import { requestSyncNow, syncNow } from "@/lib/gateways/sync-status";
import { drainTelegramGateway } from "@/lib/gateways/telegram";
import { isDesktopRuntime, isMobileRuntime } from "@/lib/runtime/app-runtime";
import { invokeDesktop } from "@/lib/runtime/desktop-commands";

function kickDesktopSync() {
  requestSyncNow();
}

/**
 * Best-effort memicu antrean & pengiriman Telegram segera setelah batch dibuat
 * atau statusnya berubah, tanpa menghalangi respons UI bila sedang offline.
 */
function triggerPayrollTelegramNotify() {
  void (async () => {
    try {
      if (isDesktopRuntime()) {
        await syncNow();
      }
      await drainTelegramGateway();
    } catch {
      // Offline / gagal sementara: siklus AutoTelegramRunner akan menyusul.
    }
  })();
}

export interface SalaryConfigRow {
  id: string;
  id_karyawan: string;
  rate_per_hour: number;
  ptkp_status: string;
  effective_date: string;
  created_by: string;
  created_at: string;
  /** `HOURLY` = per jam + lembur; `FLAT_DAILY` = tarif harian tetap. */
  salary_type: SalaryType;
  /** Hanya bermakna untuk `FLAT_DAILY`; selain itu 0. */
  daily_rate: number;
}

export interface OvertimeTierRuleRow {
  id: string;
  rule_type: "HARI_KERJA" | "HARI_LIBUR";
  tier_order: number;
  hour_start: number;
  hour_end: number | null;
  multiplier: number;
  is_active: number;
}

export interface PayrollComponentRow {
  id: string;
  name: string;
  category: "ALLOWANCE" | "DEDUCTION";
  calc_type: "FIXED" | "PERCENTAGE";
  default_value: number;
  applies_to: string;
  is_active: number;
  /** 1 = tunjangan tetap, ikut dasar BPJS (v45). Hanya ALLOWANCE. */
  dasar_bpjs: number;
  /** Dasar hitung komponen persentase: `BASIC` (gaji pokok) | `GROSS` (bruto). */
  basis_persen?: BasisPersen;
}

export interface HolidayWorkEntry {
  tanggal: string;
  jam: number;
  alasan: string;
}

export interface PayrollComponentBreakdownItem {
  id: string;
  name: string;
  category: string;
  calc_type: string;
  basis_persen?: BasisPersen;
  base_amount?: number;
  rate: number;
  nominal: number;
}

export interface BulkSalaryConfigInput {
  salary_type: SalaryType;
  rate_per_hour: number;
  daily_rate: number;
  ptkp_status: string;
  effective_date: string;
  jenis_personil?: string | null;
  divisi?: string | null;
  id_cabang?: string | null;
  overwrite_existing: boolean;
}

export interface BulkSalaryConfigResult {
  total_applied: number;
  total_skipped: number;
  total_candidates: number;
}

export interface TaxRuleRow {
  id: string;
  category: "TER_A" | "TER_B" | "TER_C" | "PASAL_17";
  bracket_min: number;
  bracket_max: number | null;
  rate_percentage: number;
  effective_date: string;
}

export interface BpjsRuleRow {
  id: string;
  component_code: string;
  component_name: string;
  rate_percentage: number;
  wage_cap: number | null;
  effective_date: string;
}

export interface PayrollRecapRow {
  id_karyawan: string;
  nama_karyawan: string;
  divisi: string;
  rate_per_hour: number;
  ptkp_status: string;
  total_hadir: number;
  total_terlambat_menit: number;
  total_regular_hours: number;
  total_overtime_hours: number;
  total_overtime_index: number;
  /**
   * Jam kerja pada tanggal hari libur (jam_kerja + lembur hari itu).
   *
   * Menurut PP 35/2021 tidak ada "jam kerja biasa" pada hari libur resmi, jadi
   * angka ini SENGAJA di luar total_regular_hours/total_overtime_hours.
   */
  total_holiday_hours: number;
  /** Indeks jenjang HARI_LIBUR untuk jam di atas. */
  total_holiday_overtime_index: number;
  est_basic_salary: number;
  est_overtime_salary: number;
  est_gross_salary: number;
  est_total_allowance: number;
  est_total_deduction: number;
  est_bpjs_employee: number;
  est_pph21: number;
  est_net_salary: number;
  salary_type: SalaryType;
  daily_rate: number;
  /** Tanggal unik berstatus Hadir (dasar upah `FLAT_DAILY`). */
  days_present: number;
  /** Pengajuan cuti/izin/sakit `Dibayar` (HRIS v37), sudah termasuk di hari dan jam. */
  cuti_dibayar_hari?: number;
  cuti_dibayar_menit?: number;
  /** Mode lembur saat rekap dihitung (HRIS v38). */
  lembur_mode?: string;
  /** Mode `spl`: jam lembur di tanggal tanpa SPL (menit), tidak dibayar. */
  lembur_tanpa_spl_menit?: number;
  /** Mode `spl`: seluruh menit lembur/libur yang tidak dibayar. */
  lembur_dipotong_menit?: number;
  /** Reimbursement mode `gaji` (HRIS v39), sudah termasuk gaji bersih. */
  est_reimburse?: number;
  est_kasbon?: number;
  est_workday_overtime_salary?: number;
  est_holiday_salary?: number;
  total_hari_kerja?: number;
  total_hari_libur?: number;
  holiday_dates?: HolidayWorkEntry[];
  components_breakdown?: PayrollComponentBreakdownItem[];
}

export interface PayrollRunRow {
  id: string;
  idempotency_key: string;
  period_start: string;
  period_end: string;
  status: "DRAFT" | "SUBMITTED" | "REVIEWED" | "APPROVED" | "PAID" | "REJECTED";
  total_gross_payout: number;
  total_net_payout: number;
  total_employees: number;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface PayrollItemRow {
  id: string;
  payroll_run_id: string;
  id_karyawan: string;
  nama_karyawan: string;
  divisi: string;
  ptkp_status: string;
  total_regular_hours: number;
  total_overtime_hours: number;
  total_overtime_index: number;
  total_holiday_hours: number;
  total_holiday_overtime_index: number;
  rate_per_hour: number;
  basic_salary: number;
  overtime_salary: number;
  gross_salary: number;
  total_allowances: number;
  total_deductions: number;
  bpjs_employee_total: number;
  bpjs_company_total: number;
  pph21_amount: number;
  net_salary: number;
  breakdown_snapshot: string;
  created_at: string;
  salary_type: SalaryType;
  daily_rate: number;
  days_present: number;
}

export interface PayrollAuditLogRow {
  id: string;
  payroll_run_id: string;
  action: string;
  old_status: string | null;
  new_status: string;
  performed_by: string;
  notes: string | null;
  created_at: string;
}

export interface PayrollRunDetail {
  run: PayrollRunRow;
  items: PayrollItemRow[];
  audit_logs: PayrollAuditLogRow[];
}

export async function getSalaryConfigs(
  search?: string,
): Promise<SalaryConfigRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<SalaryConfigRow[]>("desktop_get_salary_configs", {
      search,
    });
  }
  const response = await requestWebApi<{ data: SalaryConfigRow[] }>(
    "/api/payroll/config/salary",
    "POST",
    { search },
  );
  return response.data;
}

export async function saveSalaryConfig(
  draft: Partial<SalaryConfigRow>,
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_salary_config", {
      draft,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/salary",
    "PUT",
    { draft },
  );
  return response.sukses;
}

/**
 * Menerapkan tarif harian tetap ke seluruh karyawan aktif (`divisi` kosong)
 * atau satu divisi. Mengembalikan jumlah karyawan yang diperbarui.
 */
export async function bulkApplyFlatDaily(input: {
  divisi?: string;
  dailyRate: number;
  effectiveDate: string;
}): Promise<number> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<number>(
      "desktop_bulk_apply_flat_daily",
      {
        divisi: input.divisi || null,
        dailyRate: input.dailyRate,
        effectiveDate: input.effectiveDate,
      },
    );
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean; jumlah: number }>(
    "/api/payroll/config/salary",
    "PATCH",
    {
      divisi: input.divisi || null,
      daily_rate: input.dailyRate,
      effective_date: input.effectiveDate,
    },
  );
  return response.jumlah;
}

/**
 * Menerapkan rate gaji (`HOURLY` atau `FLAT_DAILY`) secara massal berdasarkan
 * cakupan karyawan aktif. Default `overwrite_existing = false` hanya mengisi
 * karyawan yang belum punya konfigurasi gaji.
 */
export async function saveSalaryConfigsBulk(
  input: BulkSalaryConfigInput,
): Promise<BulkSalaryConfigResult> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<BulkSalaryConfigResult>(
      "desktop_save_salary_configs_bulk",
      { input },
    );
    kickDesktopSync();
    return result;
  }
  return requestWebApi<BulkSalaryConfigResult>(
    "/api/payroll/config/salary/bulk",
    "POST",
    input,
  );
}

export async function deleteSalaryConfig(id: string): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>(
      "desktop_delete_salary_config",
      { id },
    );
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/salary",
    "DELETE",
    { id },
  );
  return response.sukses;
}

export async function getOvertimeRules(): Promise<OvertimeTierRuleRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<OvertimeTierRuleRow[]>("desktop_get_overtime_rules");
  }
  const response = await requestWebApi<{ data: OvertimeTierRuleRow[] }>(
    "/api/payroll/config/overtime",
    "POST",
  );
  return response.data;
}

export async function saveOvertimeRule(
  draft: Partial<OvertimeTierRuleRow>,
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_overtime_rule", {
      draft,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/overtime",
    "PUT",
    { draft },
  );
  return response.sukses;
}

export async function deleteOvertimeRule(id: string): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>(
      "desktop_delete_overtime_rule",
      { id },
    );
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/overtime",
    "DELETE",
    { id },
  );
  return response.sukses;
}

export async function saveOvertimeRules(
  rules: OvertimeTierRuleRow[],
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_overtime_rules", {
      rules,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/overtime",
    "PUT",
    { rules },
  );
  return response.sukses;
}

export async function getPayrollComponents(): Promise<PayrollComponentRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<PayrollComponentRow[]>(
      "desktop_get_payroll_components",
    );
  }
  const response = await requestWebApi<{ data: PayrollComponentRow[] }>(
    "/api/payroll/config/components",
    "POST",
  );
  return response.data;
}

export async function savePayrollComponent(
  draft: Partial<PayrollComponentRow>,
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>(
      "desktop_save_payroll_component",
      { draft },
    );
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/components",
    "PUT",
    { draft },
  );
  return response.sukses;
}

export async function deletePayrollComponent(id: string): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>(
      "desktop_delete_payroll_component",
      { id },
    );
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/components",
    "DELETE",
    { id },
  );
  return response.sukses;
}

export async function getTaxRules(): Promise<TaxRuleRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<TaxRuleRow[]>("desktop_get_tax_rules");
  }
  const response = await requestWebApi<{ data: TaxRuleRow[] }>(
    "/api/payroll/config/tax",
    "POST",
  );
  return response.data;
}

export async function saveTaxRule(
  draft: Partial<TaxRuleRow>,
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_tax_rule", {
      draft,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/tax",
    "PUT",
    { draft },
  );
  return response.sukses;
}

export async function deleteTaxRule(id: string): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_delete_tax_rule", {
      id,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/tax",
    "DELETE",
    { id },
  );
  return response.sukses;
}

export async function saveTaxRules(rules: TaxRuleRow[]): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_tax_rules", {
      rules,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/tax",
    "PUT",
    { rules },
  );
  return response.sukses;
}

export async function getBpjsRules(): Promise<BpjsRuleRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<BpjsRuleRow[]>("desktop_get_bpjs_rules");
  }
  const response = await requestWebApi<{ data: BpjsRuleRow[] }>(
    "/api/payroll/config/bpjs",
    "POST",
  );
  return response.data;
}

export async function saveBpjsRule(
  draft: Partial<BpjsRuleRow>,
): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_bpjs_rule", {
      draft,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/bpjs",
    "PUT",
    { draft },
  );
  return response.sukses;
}

export async function deleteBpjsRule(id: string): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_delete_bpjs_rule", {
      id,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/bpjs",
    "DELETE",
    { id },
  );
  return response.sukses;
}

export async function saveBpjsRules(rules: BpjsRuleRow[]): Promise<boolean> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<boolean>("desktop_save_bpjs_rules", {
      rules,
    });
    kickDesktopSync();
    return result;
  }
  const response = await requestWebApi<{ sukses: boolean }>(
    "/api/payroll/config/bpjs",
    "PUT",
    { rules },
  );
  return response.sukses;
}

export async function getPayrollRecap(
  periodStart: string,
  periodEnd: string,
): Promise<PayrollRecapRow[]> {
  // Desktop DAN Mobile: Mobile mendaftarkan `desktop_get_payroll_recap` dari
  // modul `payroll_admin` (salinan persis modul Desktop). Dulu Mobile memakai
  // `mobile_get_payroll_recap` dengan salinan kalkulatornya sendiri yang tidak
  // mengenal jam hari libur, sehingga estimasi di HP berbeda dari batch.
  if (isDesktopRuntime()) {
    return invokeDesktop<PayrollRecapRow[]>("desktop_get_payroll_recap", {
      periodStart,
      periodEnd,
    });
  }
  const response = await requestWebApi<{ data: PayrollRecapRow[] }>(
    "/api/payroll/recap",
    "POST",
    {
      periodStart,
      periodEnd,
    },
  );
  return response.data;
}

export async function createPayrollRun(
  idempotencyKey: string,
  periodStart: string,
  periodEnd: string,
): Promise<PayrollRunRow> {
  if (isDesktopRuntime()) {
    // PPh 21 dan BPJS per masa membaca run lain di bulan dan tahun yang sama
    // dari SQLite lokal (fase 13, §29.3). Tarik dulu run perangkat lain; bila
    // offline, run tetap dibuat dan masa terakhir yang mengoreksi.
    try {
      await syncNow();
    } catch {
      // Sengaja diteruskan: offline-first.
    }
    const result = await invokeDesktop<PayrollRunRow>(
      "desktop_create_payroll_run",
      {
        idempotencyKey,
        periodStart,
        periodEnd,
      },
    );
    kickDesktopSync();
    triggerPayrollTelegramNotify();
    return result;
  }
  const response = await requestWebApi<{ data: PayrollRunRow }>(
    "/api/payroll/runs",
    "PUT",
    {
      idempotencyKey,
      periodStart,
      periodEnd,
    },
  );
  triggerPayrollTelegramNotify();
  return response.data;
}

export async function listPayrollRuns(
  status?: string,
): Promise<PayrollRunRow[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<PayrollRunRow[]>("desktop_list_payroll_runs", {
      status,
    });
  }
  const response = await requestWebApi<{ data: PayrollRunRow[] }>(
    "/api/payroll/runs",
    "POST",
    { status },
  );
  return response.data;
}

export async function getPayrollRunDetail(
  runId: string,
): Promise<PayrollRunDetail> {
  if (isDesktopRuntime()) {
    return invokeDesktop<PayrollRunDetail>("desktop_get_payroll_run_detail", {
      runId,
    });
  }
  const response = await requestWebApi<PayrollRunDetail>(
    "/api/payroll/runs",
    "POST",
    { runId },
  );
  return response;
}

export async function transitionPayrollStatus(
  runId: string,
  targetStatus: string,
  notes?: string,
  /** Akun Kas/Bank sumber pembayaran gaji; hanya dipakai saat PAID. */
  idAkunBayar?: string,
): Promise<PayrollRunRow> {
  if (isDesktopRuntime()) {
    const result = await invokeDesktop<PayrollRunRow>(
      "desktop_transition_payroll_status",
      {
        runId,
        targetStatus,
        notes,
        idAkunBayar,
      },
    );
    kickDesktopSync();
    triggerPayrollTelegramNotify();
    return result;
  }
  const response = await requestWebApi<{ data: PayrollRunRow }>(
    "/api/payroll/runs",
    "PATCH",
    {
      runId,
      targetStatus,
      notes,
      idAkunBayar,
    },
  );
  triggerPayrollTelegramNotify();
  return response.data;
}

export interface MobileSlipSummary {
  id: string;
  payroll_run_id: string;
  period_start: string;
  period_end: string;
  status: string;
  net_salary: number;
  created_at: string;
}

export interface MobileSlipDetail {
  id: string;
  payroll_run_id: string;
  id_karyawan: string;
  nama_karyawan: string;
  divisi: string;
  ptkp_status: string;
  period_start: string;
  period_end: string;
  total_hadir?: number;
  total_regular_hours: number;
  total_overtime_hours: number;
  total_overtime_index: number;
  total_holiday_hours?: number;
  total_holiday_overtime_index?: number;
  rate_per_hour: number;
  basic_salary: number;
  overtime_salary: number;
  gross_salary: number;
  total_allowances: number;
  total_deductions: number;
  bpjs_employee_total: number;
  bpjs_company_total: number;
  pph21_amount: number;
  net_salary: number;
  breakdown_snapshot: string;
  created_at: string;
  salary_type?: SalaryType;
  daily_rate?: number;
  days_present?: number;
  workday_overtime_salary?: number;
  holiday_salary?: number;
  total_hari_kerja?: number;
  total_hari_libur?: number;
  holiday_dates?: HolidayWorkEntry[];
  components_breakdown?: PayrollComponentBreakdownItem[];
}

export async function getEmployeePayrollEstimate(
  idKaryawan: string,
  periodStart: string,
  periodEnd: string,
): Promise<MobileSlipDetail> {
  const recap = await getPayrollRecap(periodStart, periodEnd);
  const row = recap.find((r) => r.id_karyawan === idKaryawan);
  if (!row) {
    return {
      id: `EST-${idKaryawan}`,
      payroll_run_id: "ESTIMATE",
      id_karyawan: idKaryawan,
      nama_karyawan: "",
      divisi: "",
      ptkp_status: "TK/0",
      period_start: periodStart,
      period_end: periodEnd,
      total_hadir: 0,
      total_regular_hours: 0,
      total_overtime_hours: 0,
      total_overtime_index: 0,
      total_holiday_hours: 0,
      total_holiday_overtime_index: 0,
      rate_per_hour: 0,
      basic_salary: 0,
      overtime_salary: 0,
      gross_salary: 0,
      total_allowances: 0,
      total_deductions: 0,
      bpjs_employee_total: 0,
      bpjs_company_total: 0,
      pph21_amount: 0,
      net_salary: 0,
      breakdown_snapshot: "{}",
      created_at: new Date().toISOString(),
    };
  }
  return {
    id: `EST-${row.id_karyawan}`,
    payroll_run_id: "ESTIMATE",
    id_karyawan: row.id_karyawan,
    nama_karyawan: row.nama_karyawan,
    divisi: row.divisi,
    ptkp_status: row.ptkp_status,
    period_start: periodStart,
    period_end: periodEnd,
    total_hadir: row.total_hadir,
    total_regular_hours: row.total_regular_hours,
    total_overtime_hours: row.total_overtime_hours,
    total_overtime_index: row.total_overtime_index,
    total_holiday_hours: row.total_holiday_hours,
    total_holiday_overtime_index: row.total_holiday_overtime_index,
    rate_per_hour: row.rate_per_hour,
    basic_salary: row.est_basic_salary,
    overtime_salary: row.est_overtime_salary,
    gross_salary: row.est_gross_salary,
    total_allowances: row.est_total_allowance,
    total_deductions: row.est_total_deduction,
    bpjs_employee_total: row.est_bpjs_employee,
    bpjs_company_total: 0,
    pph21_amount: row.est_pph21,
    net_salary: row.est_net_salary,
    salary_type: row.salary_type,
    daily_rate: row.daily_rate,
    days_present: row.days_present,
    workday_overtime_salary: row.est_workday_overtime_salary,
    holiday_salary: row.est_holiday_salary,
    total_hari_kerja: row.total_hari_kerja,
    total_hari_libur: row.total_hari_libur,
    holiday_dates: row.holiday_dates ?? [],
    components_breakdown: row.components_breakdown ?? [],
    breakdown_snapshot: JSON.stringify({
      salary_type: row.salary_type,
      daily_rate: row.daily_rate,
      days_present: row.days_present,
      total_hari_kerja: row.total_hari_kerja ?? 0,
      total_hari_libur: row.total_hari_libur ?? 0,
      holiday_dates: row.holiday_dates ?? [],
      rate_per_hour: row.rate_per_hour,
      regular_hours: row.total_regular_hours,
      overtime_hours: row.total_overtime_hours,
      overtime_index: row.total_overtime_index,
      holiday_hours: row.total_holiday_hours,
      holiday_overtime_index: row.total_holiday_overtime_index,
      basic_salary: row.est_basic_salary,
      overtime_salary: row.est_overtime_salary,
      workday_overtime_salary: row.est_workday_overtime_salary ?? 0,
      holiday_salary: row.est_holiday_salary ?? 0,
      components: row.components_breakdown ?? [],
    }),
    created_at: new Date().toISOString(),
  };
}

export async function getMyPayrollSlips(
  idKaryawan: string,
): Promise<MobileSlipSummary[]> {
  // Jalur "kumpulkan semua run lalu ambil detailnya" di bawah memanggil satu
  // command per batch. Mobile punya command khusus yang membaca tabel hasil
  // sync dalam SATU query — jauh lebih ringan di perangkat genggam.
  if (isMobileRuntime()) {
    const slips = await invokeDesktop<MobileSlipSummary[]>(
      "mobile_get_my_payroll_slips",
      { idKaryawan },
    );
    return slips.filter(
      (slip) => slip.status === "PAID" || slip.status === "APPROVED",
    );
  }
  const runs = await listPayrollRuns();
  const paidRuns = runs.filter(
    (r) => r.status === "PAID" || r.status === "APPROVED",
  );
  const result: MobileSlipSummary[] = [];
  for (const run of paidRuns) {
    try {
      const detail = await getPayrollRunDetail(run.id);
      const myItem = detail.items.find((it) => it.id_karyawan === idKaryawan);
      if (myItem) {
        result.push({
          id: myItem.id,
          payroll_run_id: run.id,
          period_start: run.period_start,
          period_end: run.period_end,
          status: run.status,
          net_salary: myItem.net_salary,
          created_at: myItem.created_at,
        });
      }
    } catch {
      // Ignore run details that fail
    }
  }
  return result;
}

export async function getPayrollSlipDetail(
  slipId: string,
): Promise<MobileSlipDetail> {
  if (isMobileRuntime()) {
    const detail = await invokeDesktop<Omit<MobileSlipDetail, "total_hadir">>(
      "mobile_get_payroll_slip_detail",
      { payrollItemId: slipId },
    );
    // `total_hadir` tidak disimpan pada baris slip; hanya dipakai layar estimasi.
    return { ...detail, total_hadir: 0 };
  }
  const runs = await listPayrollRuns();
  for (const run of runs) {
    try {
      const detail = await getPayrollRunDetail(run.id);
      const item = detail.items.find((it) => it.id === slipId);
      if (item) {
        return {
          id: item.id,
          payroll_run_id: run.id,
          id_karyawan: item.id_karyawan,
          nama_karyawan: item.nama_karyawan,
          divisi: item.divisi,
          ptkp_status: item.ptkp_status,
          period_start: run.period_start,
          period_end: run.period_end,
          total_regular_hours: item.total_regular_hours,
          total_overtime_hours: item.total_overtime_hours,
          total_overtime_index: item.total_overtime_index,
          total_holiday_hours: item.total_holiday_hours,
          total_holiday_overtime_index: item.total_holiday_overtime_index,
          rate_per_hour: item.rate_per_hour,
          basic_salary: item.basic_salary,
          overtime_salary: item.overtime_salary,
          gross_salary: item.gross_salary,
          total_allowances: item.total_allowances,
          total_deductions: item.total_deductions,
          bpjs_employee_total: item.bpjs_employee_total,
          bpjs_company_total: item.bpjs_company_total,
          pph21_amount: item.pph21_amount,
          net_salary: item.net_salary,
          breakdown_snapshot: item.breakdown_snapshot,
          created_at: item.created_at,
          salary_type: item.salary_type,
          daily_rate: item.daily_rate,
          days_present: item.days_present,
        };
      }
    } catch {
      // Baris yang bentuknya tidak dikenali dilewati, bukan menjatuhkan
      // seluruh daftar. Satu baris payroll lama berskema berbeda tidak boleh
      // membuat riwayat penggajian gagal tampil seluruhnya.
    }
  }
  throw new Error("Slip gaji tidak ditemukan.");
}
