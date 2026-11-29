import "server-only";

import type { Client } from "@libsql/client";
import {
  cutiDibayar,
  lemburSpl,
  reimburseGaji,
} from "@/lib/services/hr-pengajuan";
import { pinjamanAktif } from "@/lib/services/loan";
import {
  applyHolidayFallback,
  type BpjsRule,
  type ComponentBreakdownEntry,
  calculateEmployeePay,
  type OvertimeTierRule,
  type PayrollComponent,
  type TaxRule,
} from "@/lib/services/payroll-calculator";
import { HARI_HADIR_SQL } from "@/lib/validations/driver";
import { karyawanRekap } from "@/lib/validations/hr-keluar";
import { komponenKasbon, potongKasbon } from "@/lib/validations/loan";
import {
  type HasilPph,
  type ItemPembanding,
  KOLOM_PAJAK_SQL,
  masa,
  RUN_TAHUN_SQL,
  ringkasPembanding,
  statusPph,
} from "@/lib/validations/pajak";

export interface HolidayWorkEntry {
  tanggal: string;
  jam: number;
  alasan: string;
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
   * Seluruh jam kerja yang jatuh pada tanggal hari libur aktif.
   *
   * Menurut PP 35/2021 tidak ada "jam kerja biasa" pada hari libur resmi: SETIAP
   * jam yang dikerjakan hari itu dihitung lembur. Karena itu nilainya adalah
   * jam_kerja + lembur pada tanggal tersebut, dan ia sengaja TIDAK ikut
   * `total_regular_hours`/`total_overtime_hours`.
   */
  total_holiday_hours: number;
  /** Indeks hasil `total_holiday_hours` melewati jenjang HARI_LIBUR. */
  total_holiday_overtime_index: number;
  est_basic_salary: number;
  est_overtime_salary: number;
  est_gross_salary: number;
  est_total_allowance: number;
  est_total_deduction: number;
  est_bpjs_employee: number;
  est_pph21: number;
  est_net_salary: number;
  /** Cicilan kasbon yang ikut dipotong; sudah termasuk di `est_total_deduction`. */
  est_kasbon: number;
  salary_type: string;
  daily_rate: number;
  /**
   * Tanggal unik berstatus Hadir. Berbeda dengan `total_hadir` (jumlah baris):
   * sesi PENGGANTI di tanggal yang sama tidak menambah hari. Sudah termasuk
   * `cuti_dibayar_hari`.
   */
  days_present: number;
  /** Pengajuan cuti/izin/sakit `Dibayar` (HRIS v37), cermin Rust. */
  cuti_dibayar_hari: number;
  cuti_dibayar_menit: number;
  /** Mode lembur saat rekap dihitung (`otomatis`/`spl`, HRIS v38). */
  lembur_mode: string;
  /** Mode `spl`: jam lembur di tanggal tanpa SPL (menit), tidak dibayar. */
  lembur_tanpa_spl_menit: number;
  /** Mode `spl`: seluruh menit lembur/libur yang tidak dibayar. */
  lembur_dipotong_menit: number;
  /**
   * Mode `gaji` (HRIS v39): reimbursement yang ditambahkan ke gaji bersih
   * setelah kasbon; tidak ikut bruto, PPh 21, dan BPJS.
   */
  est_reimburse: number;
  /** Konteks masa pajak (fase 13), dibaca `KOLOM_PAJAK_SQL`; cermin Rust. */
  jenis_personil: string | null;
  keluar_pada: string | null;
  ptkp_awal_tahun: string;
  /** Hasil `hitungPph` (metode, kategori, tanda) untuk layar rekap. */
  pajak: HasilPph;
  est_workday_overtime_salary: number;
  est_holiday_salary: number;
  total_hari_kerja: number;
  total_hari_libur: number;
  holiday_dates: HolidayWorkEntry[];
  components_breakdown: ComponentBreakdownEntry[];
  // Extra fields (not part of the Rust PayrollRecapRow response shape, but
  // needed by run creation to build payroll_items without recomputing).
  breakdown_snapshot: string;
  bpjs_company_total: number;
}

async function loadOvertimeTiers(
  client: Client,
  ruleType: string,
): Promise<OvertimeTierRule[]> {
  const result = await client.execute({
    sql: `SELECT id, rule_type, tier_order, hour_start, hour_end, multiplier, is_active
          FROM overtime_tier_rules
          WHERE rule_type = ? AND is_active = 1
          ORDER BY tier_order ASC;`,
    args: [ruleType],
  });
  return result.rows.map((row) => ({
    id: String(row.id),
    rule_type: String(row.rule_type),
    tier_order: Number(row.tier_order),
    hour_start: Number(row.hour_start),
    hour_end: row.hour_end === null ? null : Number(row.hour_end),
    multiplier: Number(row.multiplier),
    is_active: Number(row.is_active),
  }));
}

async function loadPayrollComponents(
  client: Client,
): Promise<PayrollComponent[]> {
  const result = await client.execute(
    `SELECT id, name, category, calc_type, default_value, applies_to, is_active, dasar_bpjs,
            COALESCE(basis_persen, 'BASIC') AS basis_persen
     FROM payroll_components
     WHERE is_active = 1
     ORDER BY category, name ASC;`,
  );
  return result.rows.map((row) => ({
    id: String(row.id),
    name: String(row.name),
    category: String(row.category),
    calc_type: String(row.calc_type),
    default_value: Number(row.default_value),
    applies_to: String(row.applies_to),
    is_active: Number(row.is_active),
    dasar_bpjs: Number(row.dasar_bpjs ?? 0),
    basis_persen: String(row.basis_persen ?? "BASIC"),
  }));
}

/**
 * Rincian tanggal absensi yang jatuh pada hari libur resmi atau di luar hari
 * kerja shift. Cerminan `load_holiday_work_entries` di `payroll/commands.rs`.
 */
async function loadHolidayWorkEntries(
  client: Client,
  periodStart: string,
  periodEnd: string,
): Promise<Map<string, HolidayWorkEntry[]>> {
  const result = await client.execute({
    sql: `SELECT
            ah.id_karyawan,
            ah.tanggal,
            SUM(COALESCE(ah.jam_kerja, 0) + COALESCE(ah.lembur, 0)) AS total_menit,
            MAX(hl.nama_libur) AS nama_libur
          FROM absensi_harian ah
          LEFT JOIN tbl_hari_libur hl ON hl.tanggal = ah.tanggal AND hl.status_aktif = 1
          LEFT JOIN tbl_shift sh ON sh.id_shift = ah.id_shift
          WHERE ah.tanggal >= ?1 AND ah.tanggal <= ?2
            AND (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0)
            AND (COALESCE(ah.jam_kerja, 0) + COALESCE(ah.lembur, 0)) > 0
          GROUP BY ah.id_karyawan, ah.tanggal
          ORDER BY ah.tanggal ASC;`,
    args: [periodStart, periodEnd],
  });
  const map = new Map<string, HolidayWorkEntry[]>();
  for (const row of result.rows) {
    const id = String(row.id_karyawan);
    const namaLibur =
      row.nama_libur === null || row.nama_libur === undefined
        ? ""
        : String(row.nama_libur).trim();
    const list = map.get(id) ?? [];
    list.push({
      tanggal: String(row.tanggal),
      jam: Math.round((Number(row.total_menit ?? 0) / 60) * 100) / 100,
      alasan: namaLibur
        ? `Hari libur: ${namaLibur}`
        : "Di luar hari kerja shift",
    });
    map.set(id, list);
  }
  return map;
}

/**
 * Item run pembanding per karyawan (`RUN_TAHUN_SQL`, kembar Rust
 * `muat_pembanding`). Dibaca sebelum run baru ditulis.
 */
async function loadPembanding(
  client: Client,
  periodStart: string,
): Promise<Map<string, ItemPembanding[]>> {
  const result = await client.execute({
    sql: RUN_TAHUN_SQL,
    args: [periodStart],
  });
  const hasil = new Map<string, ItemPembanding[]>();
  for (const row of result.rows) {
    const id = String(row.id_karyawan);
    const daftar = hasil.get(id) ?? [];
    daftar.push({
      masa: String(row.masa),
      gross_salary: Number(row.gross_salary),
      pph21_amount: Number(row.pph21_amount),
      salary_type: String(row.salary_type),
      breakdown_snapshot: String(row.breakdown_snapshot),
    });
    hasil.set(id, daftar);
  }
  return hasil;
}

/**
 * Tarif pajak yang BERLAKU pada akhir periode, bukan seluruh isi tabelnya.
 *
 * `effective_date` sudah ada di skema dan didokumentasikan sebagai kunci
 * generasi tarif, tetapi tidak pernah dipakai menyaring: tabelnya dibaca utuh,
 * lalu pencarian tarif (kini `tarifTer`) memakai bracket PERTAMA yang cocok. Menambahkan
 * tabel TER tahun depan membuat periode berjalan memakai bracket yang
 * urutannya tidak ditentukan siapa pun. Bahkan tanpa generasi ganda, tarif
 * yang berlakunya masih di MASA DEPAN pun ikut terpakai hari ini.
 *
 * SQL-nya sama persis dengan `load_tax_rules` di `payroll/commands.rs`.
 */
async function loadTaxRules(
  client: Client,
  periodEnd: string,
): Promise<TaxRule[]> {
  const result = await client.execute({
    sql: `SELECT id, category, bracket_min, bracket_max, rate_percentage, effective_date
     FROM tax_rules
     WHERE effective_date = COALESCE(
       (SELECT MAX(t2.effective_date) FROM tax_rules t2
         WHERE t2.category = tax_rules.category AND t2.effective_date <= ?),
       (SELECT MIN(t3.effective_date) FROM tax_rules t3
         WHERE t3.category = tax_rules.category)
     )
     ORDER BY category, bracket_min ASC;`,
    args: [periodEnd],
  });
  return result.rows.map((row) => ({
    id: String(row.id),
    category: String(row.category),
    bracket_min: Number(row.bracket_min),
    bracket_max: row.bracket_max === null ? null : Number(row.bracket_max),
    rate_percentage: Number(row.rate_percentage),
    effective_date: String(row.effective_date),
  }));
}

/**
 * Iuran BPJS yang BERLAKU pada akhir periode.
 *
 * Alasannya sama dengan `loadTaxRules`. SQL-nya sama persis dengan
 * `load_bpjs_rules` di `payroll/commands.rs`.
 */
async function loadBpjsRules(
  client: Client,
  periodEnd: string,
): Promise<BpjsRule[]> {
  const result = await client.execute({
    sql: `SELECT id, component_code, component_name, rate_percentage, wage_cap, effective_date
     FROM bpjs_rules
     WHERE effective_date = COALESCE(
       (SELECT MAX(b2.effective_date) FROM bpjs_rules b2
         WHERE b2.component_code = bpjs_rules.component_code AND b2.effective_date <= ?),
       (SELECT MIN(b3.effective_date) FROM bpjs_rules b3
         WHERE b3.component_code = bpjs_rules.component_code)
     )
     ORDER BY component_code ASC;`,
    args: [periodEnd],
  });
  return result.rows.map((row) => ({
    id: String(row.id),
    component_code: String(row.component_code),
    component_name: String(row.component_name),
    rate_percentage: Number(row.rate_percentage),
    wage_cap: row.wage_cap === null ? null : Number(row.wage_cap),
    effective_date: String(row.effective_date),
  }));
}

export async function computePayrollRecap(
  client: Client,
  periodStart: string,
  periodEnd: string,
): Promise<PayrollRecapRow[]> {
  const [
    overtimeTiers,
    holidayTiers,
    components,
    taxRules,
    bpjsRules,
    aggResult,
    kasbonAktif,
    cuti,
    spl,
    reimburse,
    pembanding,
    holidayEntries,
  ] = await Promise.all([
    loadOvertimeTiers(client, "HARI_KERJA"),
    // Jenjang lembur hari libur dikonfigurasi terpisah oleh user di menu
    // "Aturan Jenjang Lembur" (rule_type = 'HARI_LIBUR'). Sebelum ini jenjang
    // itu tersimpan dan bisa disunting, tetapi tidak pernah dibaca siapa pun.
    loadOvertimeTiers(client, "HARI_LIBUR"),
    loadPayrollComponents(client),
    loadTaxRules(client, periodEnd),
    loadBpjsRules(client, periodEnd),
    client.execute({
      sql: `
          SELECT
            md.id_unik,
            md.nama,
            md.divisi,
            COALESCE(sc.rate_per_hour, 0) AS rate_per_hour,
            COALESCE(sc.ptkp_status, 'TK/0') AS ptkp_status,
            COUNT(CASE WHEN ah.status_kehadiran IN ('Hadir', 'PRESENT') THEN 1 END) AS total_hadir,
            COALESCE(SUM(ah.menit_terlambat), 0) AS total_terlambat_menit,
            COALESCE(SUM(CASE WHEN (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0) THEN 0 ELSE ah.jam_kerja END), 0) AS total_jam_kerja_menit,
            COALESCE(SUM(CASE WHEN (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0) THEN 0 ELSE ah.lembur END), 0) AS total_lembur_menit,
            COALESCE(SUM(CASE WHEN (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0)
              THEN COALESCE(ah.jam_kerja, 0) + COALESCE(ah.lembur, 0) ELSE 0 END), 0) AS total_libur_menit,
            COALESCE(sc.salary_type, 'HOURLY') AS salary_type,
            COALESCE(sc.daily_rate, 0) AS daily_rate,
            -- Hari UNIK: sesi PENGGANTI di tanggal yang sama tidak menambah hari,
            -- dan hari berlaporan perjalanan driver ikut dihitung hadir (v34).
            ${HARI_HADIR_SQL} AS days_present,
            -- Jam kerja (tanpa lembur) yang jatuh pada hari libur; dipakai
            -- applyHolidayFallback bila jenjang HARI_LIBUR tidak aktif.
            COALESCE(SUM(CASE WHEN (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0)
              THEN COALESCE(ah.jam_kerja, 0) ELSE 0 END), 0) AS total_libur_jam_kerja_menit,
            -- Status, tanggal keluar, dan PTKP awal tahun untuk masa pajak (v45).
            ${KOLOM_PAJAK_SQL},
            COUNT(DISTINCT CASE WHEN ah.status_kehadiran IN ('Hadir', 'PRESENT')
              AND (hl.tanggal IS NOT NULL OR COALESCE(instr(COALESCE(NULLIF(TRIM(sh.hari_kerja), ''), '1,2,3,4,5,6,7'), replace(strftime('%w', ah.tanggal), '0', '7')), 1) = 0)
              THEN ah.tanggal END) AS hari_libur_hadir
          FROM master_data md
          LEFT JOIN salary_configs sc ON sc.id_karyawan = md.id_unik
            AND sc.effective_date = (
              SELECT MAX(effective_date) FROM salary_configs
              WHERE id_karyawan = md.id_unik AND effective_date <= ?2
            )
          LEFT JOIN absensi_harian ah ON ah.id_karyawan = md.id_unik
            AND ah.tanggal >= ?1 AND ah.tanggal <= ?2
          -- Penanda hari libur diambil dari tanggal kerja barisnya, BUKAN dari
          -- kolom pada absensi_harian. Kolom tbl_hari_libur.tanggal UNIQUE sehingga
          -- join ini tidak pernah menggandakan baris, dan absensi lama otomatis
          -- ikut terhitung benar begitu admin melengkapi daftar hari liburnya.
          LEFT JOIN tbl_hari_libur hl ON hl.tanggal = ah.tanggal AND hl.status_aktif = 1
          -- Libur mingguan: tanggal di luar hari kerja shift barisnya ikut
          -- dihitung jam hari libur (PP 35/2021 menyamakan istirahat mingguan
          -- dengan hari libur resmi untuk lembur). replace() mengubah 0
          -- (Minggu) dari strftime('%w') menjadi 7; hari_kerja kosong = 7 hari.
          LEFT JOIN tbl_shift sh ON sh.id_shift = ah.id_shift
          -- Karyawan aktif, dan yang keluar di dalam periode ini supaya gaji
          -- terakhirnya tetap terhitung (PRD HRIS §20.6).
          WHERE ${karyawanRekap("?1")}
          GROUP BY md.id_unik
          ORDER BY md.nama ASC;
        `,
      // Bernomor (?1 = mulai, ?2 = akhir), sama dengan kueri Rust, karena
      // HARI_HADIR_SQL memakai keduanya lebih dari sekali.
      args: [periodStart, periodEnd],
    }),
    // Kasbon: jatah cicilan per BULAN menurut bulan tanggal mulai periode.
    // Cerminan `loan::pinjaman_aktif`.
    pinjamanAktif(client, periodStart.slice(0, 7)),
    // Pengajuan `Dibayar` (A-4): cermin `hr_pengajuan::cuti_dibayar` di rekap Rust.
    cutiDibayar(client, periodStart, periodEnd),
    // Mode SPL (Q-56, Q-57): cermin `hr_pengajuan::lembur_spl` di rekap Rust.
    lemburSpl(client, periodStart, periodEnd),
    // Reimbursement mode `gaji` (§19.4): cermin `hr_pengajuan::reimburse_gaji`.
    reimburseGaji(client, periodEnd),
    // Run lain di tahun pajak yang sama sampai masa ini (fase 13, §29.3).
    loadPembanding(client, periodStart),
    loadHolidayWorkEntries(client, periodStart, periodEnd),
  ]);
  const masaRun = masa(periodStart);

  return aggResult.rows.map((row) => {
    const idKaryawan = String(row.id_unik);
    // Tanpa jenjang HARI_LIBUR aktif, jam hari libur dibayar seperti hari
    // biasa. Cermin `apply_holiday_fallback` di rekap Rust.
    const [cutiHari, cutiMenit] = cuti.get(idKaryawan) ?? [0, 0];
    // Mode `spl`: lembur tanpa SPL atau melebihi SPL tidak dibayar, sebelum
    // fallback hari libur.
    const potong = spl.potong.get(idKaryawan);
    const [jamKerjaMenit, lemburMenit, liburMenit] = applyHolidayFallback(
      Number(row.total_jam_kerja_menit || 0) + cutiMenit,
      Number(row.total_lembur_menit || 0) - (potong?.lembur ?? 0),
      Number(row.total_libur_menit || 0) - (potong?.libur_total ?? 0),
      Number(row.total_libur_jam_kerja_menit || 0) -
        (potong?.libur_jam_kerja ?? 0),
      holidayTiers.length > 0,
    );
    const lemburDipotong = (potong?.lembur ?? 0) + (potong?.libur_total ?? 0);
    const lemburTanpaSpl = potong?.tanpa_spl ?? 0;
    const ratePerHour = Number(row.rate_per_hour || 0);
    const ptkpStatus = String(row.ptkp_status || "TK/0");

    const salaryType = String(row.salary_type || "HOURLY");
    const dailyRate = Number(row.daily_rate || 0);
    const daysPresent = Number(row.days_present || 0) + cutiHari;

    const regHours = jamKerjaMenit / 60;
    const otHours = lemburMenit / 60;
    const holidayHours = liburMenit / 60;
    const jenisPersonil =
      row.jenis_personil === null ? null : String(row.jenis_personil);
    const keluarPada =
      row.keluar_pada === null ? null : String(row.keluar_pada);
    const ptkpAwalTahun = String(row.ptkp_awal_tahun || "TK/0");

    // Satu fungsi untuk kedua skema, cerminan `calculate_employee_pay` di
    // payroll/engine.rs. Hasilnya dipakai pratinjau DAN pembekuan run.
    const pay = calculateEmployeePay(
      {
        idKaryawan,
        salaryType,
        ratePerHour,
        dailyRate,
        daysPresent,
        regularMinutes: jamKerjaMenit,
        overtimeMinutes: lemburMenit,
        holidayMinutes: liburMenit,
        pajak: {
          periodStart,
          periodEnd,
          jenisPersonil,
          ptkpAwalTahun,
          keluarPada,
          pembanding: ringkasPembanding(
            pembanding.get(idKaryawan) ?? [],
            masaRun,
            statusPph(jenisPersonil, salaryType),
          ),
        },
      },
      { overtimeTiers, holidayTiers, components, taxRules, bpjsRules },
    );

    // Kasbon dipotong TERAKHIR dari gaji bersih yang tersisa, aturan yang sama
    // persis dengan `loan::potong_kasbon` di pratinjau dan pembekuan Rust.
    const kasbon = potongKasbon(pay.net, kasbonAktif.get(idKaryawan) ?? []);
    // Reimbursement SESUDAH kasbon, jadi tidak bisa termakan kasbon.
    const klaimReimburse = reimburse.get(idKaryawan) ?? [];
    const estReimburse = klaimReimburse.reduce(
      (n, [, nominal]) => n + nominal,
      0,
    );
    const net = pay.net - kasbon.total + estReimburse;
    const isFlat = salaryType === "FLAT_DAILY";
    const hariLiburRaw = Number(row.hari_libur_hadir || 0);
    const totalHariLibur =
      isFlat || holidayTiers.length === 0
        ? 0
        : Math.max(0, Math.min(daysPresent, hariLiburRaw));
    const totalHariKerja =
      isFlat || holidayTiers.length === 0
        ? daysPresent
        : Math.max(0, daysPresent - totalHariLibur);
    const holidayDates =
      isFlat || holidayTiers.length === 0
        ? []
        : (holidayEntries.get(idKaryawan) ?? []);

    const breakdownSnapshot = JSON.stringify({
      salary_type: salaryType,
      daily_rate: dailyRate,
      days_present: daysPresent,
      cuti_dibayar: { hari: cutiHari, menit: cutiMenit },
      lembur_spl: {
        mode: spl.mode,
        dipotong_menit: lemburDipotong,
        tanpa_spl_menit: lemburTanpaSpl,
      },
      rate_per_hour: ratePerHour,
      regular_hours: regHours,
      overtime_hours: otHours,
      overtime_index: pay.overtimeIndex,
      holiday_hours: holidayHours,
      holiday_overtime_index: pay.holidayIndex,
      basic_salary: pay.basic,
      overtime_salary: pay.overtime,
      workday_overtime_salary: pay.workdayOvertime,
      holiday_salary: pay.holidaySalary,
      components: [...pay.components, ...komponenKasbon(kasbon.rincian)],
      bpjs: pay.bpjs,
      bpjs_masa: pay.bpjsMasa,
      tax: pay.tax,
      pajak: pay.pajak,
      kasbon: kasbon.rincian,
      reimburse: klaimReimburse.map(([id, nominal]) => ({
        id_pengajuan: id,
        nominal,
      })),
      calculated_at: new Date().toISOString(),
    });

    return {
      id_karyawan: idKaryawan,
      nama_karyawan: String(row.nama || ""),
      divisi: String(row.divisi || ""),
      rate_per_hour: ratePerHour,
      ptkp_status: ptkpStatus,
      total_hadir: Number(row.total_hadir || 0),
      total_terlambat_menit: Number(row.total_terlambat_menit || 0),
      total_regular_hours: regHours,
      total_overtime_hours: otHours,
      total_overtime_index: pay.overtimeIndex,
      total_holiday_hours: holidayHours,
      total_holiday_overtime_index: pay.holidayIndex,
      est_basic_salary: pay.basic,
      est_overtime_salary: pay.overtime,
      est_gross_salary: pay.gross,
      est_total_allowance: pay.allowance,
      est_total_deduction: pay.deduction + kasbon.total,
      est_bpjs_employee: pay.bpjsEmployee,
      est_pph21: pay.pph21,
      est_net_salary: net,
      est_kasbon: kasbon.total,
      salary_type: salaryType,
      daily_rate: dailyRate,
      days_present: daysPresent,
      cuti_dibayar_hari: cutiHari,
      cuti_dibayar_menit: cutiMenit,
      lembur_mode: spl.mode,
      lembur_tanpa_spl_menit: lemburTanpaSpl,
      lembur_dipotong_menit: lemburDipotong,
      est_reimburse: estReimburse,
      jenis_personil: jenisPersonil,
      keluar_pada: keluarPada,
      ptkp_awal_tahun: ptkpAwalTahun,
      pajak: pay.pajak,
      est_workday_overtime_salary: pay.workdayOvertime,
      est_holiday_salary: pay.holidaySalary,
      total_hari_kerja: totalHariKerja,
      total_hari_libur: totalHariLibur,
      holiday_dates: holidayDates,
      components_breakdown: pay.components,
      breakdown_snapshot: breakdownSnapshot,
      bpjs_company_total: pay.bpjsCompany,
    };
  });
}
