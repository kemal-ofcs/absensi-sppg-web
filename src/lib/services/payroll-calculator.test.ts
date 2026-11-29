import { describe, expect, mock, test } from "bun:test";

// `payroll-calculator.ts` menarik `server-only`; tes ini murni aritmetika.
mock.module("server-only", () => ({}));

/**
 * Vektor yang SAMA dieja di `payroll/engine.rs` (`mod tests`).
 *
 * Uang dihitung dua kali di repo ini — Rust untuk Desktop/Mobile, TypeScript
 * untuk Web — dan keduanya menulis ke `payroll_items` yang sama. Yang menjaga
 * keduanya tetap sepakat bukan komentar, melainkan vektor ini. Menambah kasus
 * di satu sisi tanpa sisi lain akan membuat salah satunya diam-diam menyimpang,
 * dan bentuk penyimpangannya adalah selisih rupiah di slip gaji orang.
 *
 * Empat kasus pertama adalah titik tengah sejati: `menit x tarif` habis dibagi
 * 30 tetapi tidak habis dibagi 60, sehingga nilainya tepat setengah rupiah. Di
 * sanalah kebijakan pembulatan benar-benar diuji, dan di sanalah urutan
 * bagi-lalu-kali yang lama selalu membulatkan ke BAWAH.
 */
const VEKTOR: Array<[menit: number, tarif: number, upah: number]> = [
  [11, 18750, 3438],
  [9, 18750, 2813],
  [7, 18750, 2188],
  [13, 18750, 4063],
  [60, 25000, 25000],
  [30, 25000, 12500],
  [0, 25000, 0],
  [480, 18750, 150000],
  [10080, 21875, 3675000],
];

/** Cerminan `PayrollCalculator::wage_from_minutes` di `payroll/engine.rs`. */
async function upahDariMenit(
  menit: number,
  tarifPerJam: number,
): Promise<number> {
  const { roundMoney } = await import("./payroll-calculator");
  return roundMoney((menit * tarifPerJam) / 60);
}

describe("upah dari menit", () => {
  test("membulatkan titik tengah menjauhi nol", async () => {
    for (const [menit, tarif, upah] of VEKTOR) {
      expect(await upahDariMenit(menit, tarif)).toBe(upah);
    }
  });

  /**
   * Menahan bentuk lama supaya tidak diam-diam kembali.
   *
   * `(menit / 60) * tarif` menempuh dua operasi pecahan dan galat pembagiannya
   * membuat nilai yang seharusnya jatuh tepat di titik tengah mendarat sedikit
   * di bawahnya. Tes ini menuntut perbedaan itu benar-benar ada, sehingga siapa
   * pun yang "menyederhanakan" perhitungannya kembali akan melihat tes gagal —
   * bukan menemukannya berbulan kemudian di slip gaji.
   */
  test("membagi lebih dulu kehilangan titik tengahnya", async () => {
    const { roundMoney } = await import("./payroll-calculator");
    expect(roundMoney((11 / 60) * 18750)).toBe(3437);
    expect(await upahDariMenit(11, 18750)).toBe(3438);
  });
});

/** Vektor yang SAMA dengan `VEKTOR_HARIAN` di `payroll/engine.rs`. */
const VEKTOR_HARIAN: Array<
  [
    hari: number,
    tarif: number,
    tunjangan: number,
    potongan: number,
    gross: number,
    net: number,
  ]
> = [
  [20, 150000, 0, 0, 3000000, 3000000],
  [20, 150000, 200000, 500000, 3200000, 2700000],
  [0, 150000, 0, 0, 0, 0],
  [1, 150000, 0, 500000, 150000, 0],
];

function komponen(
  id: string,
  category: string,
  value: number,
  appliesTo: string,
) {
  return {
    id,
    name: id,
    category,
    calc_type: "FIXED",
    default_value: value,
    applies_to: appliesTo,
    is_active: 1,
    dasar_bpjs: 0,
  };
}

const BPJS_JHT = [
  {
    id: "jht",
    component_code: "JHT_EMP",
    component_name: "JHT",
    rate_percentage: 2,
    wage_cap: null,
    effective_date: "2024-01-01",
  },
];

/** Cermin `konteks` di tes engine.rs: Januari penuh, tanpa run pembanding. */
async function konteks() {
  const { PEMBANDING_KOSONG } = await import("@/lib/validations/pajak");
  return {
    periodStart: "2026-01-01",
    periodEnd: "2026-01-31",
    jenisPersonil: null,
    ptkpAwalTahun: "TK/0",
    keluarPada: null,
    pembanding: { ...PEMBANDING_KOSONG, bpjs_masa: {} },
  };
}

describe("gaji harian tetap", () => {
  test("mengabaikan durasi, lembur, BPJS, dan komponen umum", async () => {
    const { calculateEmployeePay } = await import("./payroll-calculator");
    for (const [
      hari,
      tarif,
      tunjangan,
      potongan,
      gross,
      net,
    ] of VEKTOR_HARIAN) {
      const components = [
        // Komponen umum dan milik karyawan lain TIDAK berlaku.
        komponen("umum", "ALLOWANCE", 999999, "ALL"),
        komponen("lain", "DEDUCTION", 1, "K999"),
      ];
      if (tunjangan > 0) {
        components.push(komponen("makan", "ALLOWANCE", tunjangan, "K001"));
      }
      if (potongan > 0) {
        components.push(komponen("kasbon", "DEDUCTION", potongan, "K001"));
      }
      const pay = calculateEmployeePay(
        {
          idKaryawan: "K001",
          salaryType: "FLAT_DAILY",
          ratePerHour: 50000,
          dailyRate: tarif,
          daysPresent: hari,
          // 14 jam per hari: tetap tidak menambah satu rupiah pun.
          regularMinutes: hari * 480,
          overtimeMinutes: hari * 360,
          holidayMinutes: 600,
          pajak: await konteks(),
        },
        {
          overtimeTiers: [],
          holidayTiers: [],
          components,
          taxRules: [],
          bpjsRules: BPJS_JHT,
        },
      );
      expect(pay.basic).toBe(hari * tarif);
      expect(pay.overtime).toBe(0);
      expect(pay.bpjsEmployee + pay.bpjsCompany + pay.pph21).toBe(0);
      expect(pay.gross).toBe(gross);
      expect(pay.net).toBe(net);
    }
  });

  // Sejak fase 13 dasar BPJS = gaji pokok + tunjangan bertanda tetap
  // (Q-181 (a)), bukan bruto; tunjangan tanpa tanda tidak ikut.
  test("gaji per jam tetap memotong BPJS dan memakai komponen umum", async () => {
    const { calculateEmployeePay } = await import("./payroll-calculator");
    for (const [dasarBpjs, iuran] of [
      [0, 3000],
      [1, 5000],
    ]) {
      const umum = {
        ...komponen("umum", "ALLOWANCE", 100000, "ALL"),
        dasar_bpjs: dasarBpjs,
      };
      const pay = calculateEmployeePay(
        {
          idKaryawan: "K001",
          salaryType: "HOURLY",
          ratePerHour: 18750,
          dailyRate: 150000,
          daysPresent: 1,
          regularMinutes: 480,
          overtimeMinutes: 0,
          holidayMinutes: 0,
          pajak: await konteks(),
        },
        {
          overtimeTiers: [],
          holidayTiers: [],
          components: [umum],
          taxRules: [],
          bpjsRules: BPJS_JHT,
        },
      );
      expect(pay.basic).toBe(150000);
      expect(pay.gross).toBe(250000);
      expect(pay.bpjsEmployee).toBe(iuran);
      // Tanpa lapis tarif: PPh 0, ditandai, tidak diam-diam.
      expect(pay.pajak.tanda).toEqual(["tarif_tidak_ada"]);
      expect(pay.net).toBe(250000 - iuran);
    }
  });
});

// Vektor kembar `jam_hari_libur_tanpa_jenjang_dibayar_seperti_hari_biasa`.
test("jam hari libur tanpa jenjang dibayar seperti hari biasa", async () => {
  const { applyHolidayFallback } = await import("./payroll-calculator");
  expect(applyHolidayFallback(480, 60, 540, 480, true)).toEqual([480, 60, 540]);
  expect(applyHolidayFallback(480, 60, 540, 480, false)).toEqual([960, 120, 0]);
  expect(applyHolidayFallback(0, 0, 0, 0, false)).toEqual([0, 0, 0]);
});

// Vektor kembar `komponen_persentase_basis_basic_vs_gross_tiga_tahap` di `payroll/engine.rs`.
describe("komponen persentase BASIS BASIC vs GROSS dan pisah lembur/libur", () => {
  test("hitung 3 tahap: BASIC saat basic=0 tetap 0, GROSS mencakup libur + tunjangan", async () => {
    const { calculateEmployeePay } = await import("./payroll-calculator");
    const holidayTiers = [
      {
        id: "hl-1",
        rule_type: "HARI_LIBUR",
        tier_order: 1,
        hour_start: 0,
        hour_end: 8,
        multiplier: 2,
        is_active: 1,
      },
    ];
    const components = [
      {
        ...komponen("allow-basic", "ALLOWANCE", 10, "ALL"),
        calc_type: "PERCENTAGE",
        basis_persen: "BASIC",
      },
      {
        ...komponen("ded-basic", "DEDUCTION", 5, "ALL"),
        calc_type: "PERCENTAGE",
        basis_persen: "BASIC",
      },
      {
        ...komponen("allow-gross", "ALLOWANCE", 10, "ALL"),
        calc_type: "PERCENTAGE",
        basis_persen: "GROSS",
      },
      {
        ...komponen("ded-gross", "DEDUCTION", 5, "ALL"),
        calc_type: "PERCENTAGE",
        basis_persen: "GROSS",
      },
    ];
    // 8 jam kerja di hari libur, tarif 10.000/jam, index x2 = 160.000; regular 0 => basic 0.
    const pay = calculateEmployeePay(
      {
        idKaryawan: "K001",
        salaryType: "HOURLY",
        ratePerHour: 10000,
        dailyRate: 0,
        daysPresent: 1,
        regularMinutes: 0,
        overtimeMinutes: 0,
        holidayMinutes: 480,
        pajak: await konteks(),
      },
      {
        overtimeTiers: [],
        holidayTiers,
        components,
        taxRules: [],
        bpjsRules: [],
      },
    );

    expect(pay.basic).toBe(0);
    expect(pay.workdayOvertime).toBe(0);
    expect(pay.holidaySalary).toBe(160000);
    expect(pay.overtime).toBe(160000);
    // Tahap 2: allow-basic = 0, allow-gross = 10% * 160.000 = 16.000 => gross = 176.000.
    expect(pay.allowance).toBe(16000);
    expect(pay.gross).toBe(176000);
    // Tahap 3: ded-basic = 0, ded-gross = 5% * 176.000 = 8.800.
    expect(pay.deduction).toBe(8800);
    expect(pay.net).toBe(167200);
    // Rincian tetap memuat keempat komponen termasuk yang Rp 0 (agar tidak hilang diam-diam).
    expect(pay.components).toHaveLength(4);
    expect(pay.components.find((c) => c.id === "ded-basic")?.nominal).toBe(0);
    expect(pay.components.find((c) => c.id === "ded-gross")?.nominal).toBe(
      8800,
    );
    expect(pay.components.find((c) => c.id === "ded-gross")?.basis_persen).toBe(
      "GROSS",
    );
  });

  test("lembur hari kerja dan upah hari libur terpisah dan selalu berjumlah sama dengan overtime", async () => {
    const { calculateEmployeePay } = await import("./payroll-calculator");
    const overtimeTiers = [
      {
        id: "hk-1",
        rule_type: "HARI_KERJA",
        tier_order: 1,
        hour_start: 0,
        hour_end: 1,
        multiplier: 1.5,
        is_active: 1,
      },
      {
        id: "hk-2",
        rule_type: "HARI_KERJA",
        tier_order: 2,
        hour_start: 1,
        hour_end: null,
        multiplier: 2,
        is_active: 1,
      },
    ];
    const holidayTiers = [
      {
        id: "hl-1",
        rule_type: "HARI_LIBUR",
        tier_order: 1,
        hour_start: 0,
        hour_end: 8,
        multiplier: 2,
        is_active: 1,
      },
    ];
    const pay = calculateEmployeePay(
      {
        idKaryawan: "K001",
        salaryType: "HOURLY",
        ratePerHour: 18750,
        dailyRate: 0,
        daysPresent: 2,
        regularMinutes: 480,
        overtimeMinutes: 120, // 1.5 + 2.0 = 3.5 index
        holidayMinutes: 480, // 8 * 2 = 16 index
        pajak: await konteks(),
      },
      {
        overtimeTiers,
        holidayTiers,
        components: [],
        taxRules: [],
        bpjsRules: [],
      },
    );
    expect(pay.workdayOvertime).toBe(65625);
    expect(pay.holidaySalary).toBe(300000);
    expect(pay.workdayOvertime + pay.holidaySalary).toBe(pay.overtime);
  });

  test("kontrol empat mata canApprovePayrollRun dan labelTaxCategory", async () => {
    const { canApprovePayrollRun, labelTaxCategory } = await import(
      "@/lib/constants/payroll"
    );
    expect(canApprovePayrollRun("admin", "direktur")).toBe(true);
    expect(canApprovePayrollRun("admin", "admin")).toBe(false);
    expect(canApprovePayrollRun("Admin", " admin ")).toBe(false);
    expect(canApprovePayrollRun("", "admin")).toBe(true);

    expect(labelTaxCategory("PASAL_17")).toBe("Pasal 17");
    expect(labelTaxCategory("TER_A")).toBe("TER A");
    expect(labelTaxCategory("TER_B")).toBe("TER B");
    expect(labelTaxCategory("TER_C")).toBe("TER C");
  });
});
