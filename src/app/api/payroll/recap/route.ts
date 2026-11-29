import type { NextRequest } from "next/server";
import { formatTanggalOperasional } from "@/lib/attendance/time-policy";
import { requireWebPermission } from "@/lib/server/auth/authorize";
import {
  ensureServerDatabaseInitialized,
  getServerDatabase,
} from "@/lib/server/db";
import {
  noStoreJson,
  readJsonBody,
  toApiErrorResponse,
} from "@/lib/server/http/api-response";
import { assertSameOriginMutation } from "@/lib/server/http/request-security";
import { computePayrollRecap } from "@/lib/services/payroll-recap";

export const runtime = "nodejs";

export async function POST(request: NextRequest) {
  try {
    await requireWebPermission(request, "payroll.view");
    // Rekap berisi gaji seluruh karyawan, jadi
    // permintaan lintas situs yang menumpang cookie sesi ditolak.
    assertSameOriginMutation(request);
    await ensureServerDatabaseInitialized();
    const client = getServerDatabase();

    const body = await readJsonBody<{
      periodStart?: string;
      periodEnd?: string;
    }>(request);
    const periodStart =
      body.periodStart || formatTanggalOperasional(new Date());
    const periodEnd = body.periodEnd || formatTanggalOperasional(new Date());

    const recap = await computePayrollRecap(client, periodStart, periodEnd);

    const data = recap.map((row) => ({
      id_karyawan: row.id_karyawan,
      nama_karyawan: row.nama_karyawan,
      divisi: row.divisi,
      rate_per_hour: row.rate_per_hour,
      ptkp_status: row.ptkp_status,
      total_hadir: row.total_hadir,
      total_terlambat_menit: row.total_terlambat_menit,
      total_regular_hours: row.total_regular_hours,
      total_overtime_hours: row.total_overtime_hours,
      total_overtime_index: row.total_overtime_index,
      total_holiday_hours: row.total_holiday_hours,
      total_holiday_overtime_index: row.total_holiday_overtime_index,
      est_basic_salary: row.est_basic_salary,
      est_overtime_salary: row.est_overtime_salary,
      est_workday_overtime_salary: row.est_workday_overtime_salary,
      est_holiday_salary: row.est_holiday_salary,
      est_gross_salary: row.est_gross_salary,
      est_total_allowance: row.est_total_allowance,
      est_total_deduction: row.est_total_deduction,
      est_bpjs_employee: row.est_bpjs_employee,
      est_pph21: row.est_pph21,
      est_net_salary: row.est_net_salary,
      est_kasbon: row.est_kasbon,
      salary_type: row.salary_type,
      daily_rate: row.daily_rate,
      days_present: row.days_present,
      total_hari_kerja: row.total_hari_kerja,
      total_hari_libur: row.total_hari_libur,
      holiday_dates: row.holiday_dates,
      components_breakdown: row.components_breakdown,
      cuti_dibayar_hari: row.cuti_dibayar_hari,
      cuti_dibayar_menit: row.cuti_dibayar_menit,
      lembur_mode: row.lembur_mode,
      lembur_tanpa_spl_menit: row.lembur_tanpa_spl_menit,
      lembur_dipotong_menit: row.lembur_dipotong_menit,
      est_reimburse: row.est_reimburse,
      pajak: row.pajak,
    }));

    return noStoreJson({ data });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
