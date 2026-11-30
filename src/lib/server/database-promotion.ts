/**
 * Promosi database: memindahkan isi berkas hub lokal ke database bersama.
 *
 * Berbeda dari pemulihan cadangan, yang MENGGANTI seluruh isi database. Promosi
 * MENGGABUNGKAN — dan di situlah tabrakan constraint muncul. Dua perangkat yang
 * pernah berjalan sendiri-sendiri hampir pasti memakai `id` AUTOINCREMENT yang
 * sama untuk baris yang berbeda, dan bisa saja memakai kode karyawan atau
 * username yang sama untuk orang yang berbeda.
 *
 * Modul ini sengaja berisi keputusan, bukan I/O: urutan penyalinan yang
 * menghormati foreign key, deteksi tabrakan, dan pemetaan ulang id. Semuanya
 * murni sehingga bisa diuji tanpa database sungguhan — bagian yang paling mudah
 * salah justru bagian yang paling sulit diuji kalau tercampur dengan koneksi.
 */

export interface PromotionTable {
  readonly table: string;
  /**
   * Kolom kunci utama INTEGER AUTOINCREMENT.
   *
   * Nilainya berbeda arti di tiap perangkat, sehingga saat digabungkan ia WAJIB
   * dipetakan ulang dan setiap rujukannya ikut diperbarui. Tabel baru sejak
   * mode lokal ada memakai kunci TEXT buatan klien justru untuk menghindari ini.
   */
  readonly autoIncrementPk?: string;
  /** Kolom UNIQUE. Tabrakan di sini menghentikan promosi, bukan digabung diam-diam. */
  readonly uniqueColumns: readonly string[];
  /** Tabel yang WAJIB sudah tersalin lebih dulu. */
  readonly dependsOn: readonly string[];
}

/**
 * Urutan penyalinan.
 *
 * Foreign key yang benar-benar ada di skema cloud hanya lima:
 * `role_permission` → `app_role` + `app_permission`, `master_operator` →
 * `app_role`, `password_reset_request` → `master_operator`, `app_session` →
 * `master_operator`, dan `id_card` → `master_data`. Sisanya bebas urutan, tapi
 * tetap dieja di sini supaya penambahan tabel baru punya tempat yang jelas.
 */
export const PROMOTION_PLAN: readonly PromotionTable[] = [
  // Lapisan 1 — tanpa ketergantungan.
  { table: "app_permission", uniqueColumns: [], dependsOn: [] },
  {
    table: "app_role",
    autoIncrementPk: "id",
    uniqueColumns: ["role_key", "nama_role"],
    dependsOn: [],
  },
  {
    table: "master_data",
    uniqueColumns: ["kode_karyawan", "token_absensi"],
    dependsOn: [],
  },
  {
    table: "tbl_shift",
    autoIncrementPk: "id_shift",
    uniqueColumns: [],
    dependsOn: [],
  },
  {
    table: "tbl_hari_libur",
    autoIncrementPk: "id_libur",
    uniqueColumns: ["tanggal"],
    dependsOn: [],
  },
  { table: "setting_gex_system", uniqueColumns: [], dependsOn: [] },
  { table: "company_profile", uniqueColumns: [], dependsOn: [] },
  { table: "id_card_template", uniqueColumns: [], dependsOn: [] },
  { table: "app_mail_config", uniqueColumns: [], dependsOn: [] },
  { table: "hari_libur_whitelist", uniqueColumns: [], dependsOn: [] },

  // Lapisan 2 — bergantung pada lapisan 1.
  {
    table: "role_permission",
    uniqueColumns: [],
    dependsOn: ["app_role", "app_permission"],
  },
  {
    table: "master_operator",
    autoIncrementPk: "id",
    uniqueColumns: ["kode_operator", "username"],
    dependsOn: ["app_role"],
  },
  {
    table: "id_card",
    autoIncrementPk: "id_card_id",
    uniqueColumns: ["id_unik"],
    dependsOn: ["master_data"],
  },

  // Lapisan 3 — bergantung pada operator.
  {
    table: "password_reset_request",
    uniqueColumns: [],
    dependsOn: ["master_operator"],
  },

  // Lapisan 4 — data operasional, tanpa foreign key tetapi merujuk karyawan.
  {
    table: "absensi_harian",
    autoIncrementPk: "id_absensi",
    uniqueColumns: ["id_sesi"],
    dependsOn: ["master_data"],
  },
  { table: "absensi_foto", uniqueColumns: [], dependsOn: ["master_data"] },
  { table: "personil_foto", uniqueColumns: [], dependsOn: ["master_data"] },
  // Vektor wajah terdaftar (v19), berkunci `id_unik` seperti foto profil.
  { table: "personil_wajah", uniqueColumns: [], dependsOn: ["master_data"] },
  {
    table: "log_scan",
    autoIncrementPk: "id_log",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },
  {
    table: "koreksi_admin",
    autoIncrementPk: "id_koreksi",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },
  {
    table: "audit_absensi",
    autoIncrementPk: "id_audit",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },
  { table: "backup_karyawan", uniqueColumns: [], dependsOn: ["master_data"] },
  {
    table: "import_offline",
    autoIncrementPk: "id_import",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },

  // Lapisan 5 — payroll.
  { table: "salary_configs", uniqueColumns: [], dependsOn: ["master_data"] },
  { table: "overtime_tier_rules", uniqueColumns: [], dependsOn: [] },
  { table: "payroll_components", uniqueColumns: [], dependsOn: [] },
  { table: "tax_rules", uniqueColumns: [], dependsOn: [] },
  { table: "bpjs_rules", uniqueColumns: ["component_code"], dependsOn: [] },
  { table: "payroll_runs", uniqueColumns: ["idempotency_key"], dependsOn: [] },
  {
    table: "payroll_items",
    uniqueColumns: [],
    dependsOn: ["payroll_runs", "master_data"],
  },
  {
    table: "payroll_audit_logs",
    uniqueColumns: [],
    dependsOn: ["payroll_runs"],
  },

  // Lapisan 6 — inventaris (v20). Kunci TEXT buatan klien, tanpa UNIQUE.
  { table: "inventory_barang", uniqueColumns: [], dependsOn: [] },
  {
    table: "inventory_mutasi",
    uniqueColumns: [],
    dependsOn: ["inventory_barang"],
  },
  {
    table: "inventory_unit",
    uniqueColumns: [],
    dependsOn: ["inventory_barang"],
  },
  // v25 — definisi kolom tambahan barang; isinya ikut `inventory_barang`.
  { table: "inventory_kolom", uniqueColumns: [], dependsOn: [] },
  // v29 — servis aset; merujuk barang dan unitnya.
  {
    table: "inventory_servis",
    uniqueColumns: [],
    dependsOn: ["inventory_barang", "inventory_unit"],
  },
  // v30 — pengajuan pembelian, barisnya, penerimaan, dan foto penerimaan.
  { table: "inventory_pengajuan", uniqueColumns: [], dependsOn: [] },
  {
    table: "inventory_pengajuan_baris",
    uniqueColumns: [],
    dependsOn: ["inventory_pengajuan"],
  },
  {
    table: "inventory_penerimaan",
    uniqueColumns: [],
    dependsOn: ["inventory_pengajuan"],
  },
  {
    table: "inventory_penerimaan_foto",
    uniqueColumns: [],
    dependsOn: ["inventory_penerimaan"],
  },
  // v31 — kontrak cicilan pembelian, jadwal, pembayaran, dan pembatalannya.
  {
    table: "keu_cicilan",
    uniqueColumns: [],
    dependsOn: ["inventory_pengajuan"],
  },
  {
    table: "keu_cicilan_jadwal",
    uniqueColumns: [],
    dependsOn: ["keu_cicilan"],
  },
  {
    table: "keu_cicilan_bayar",
    uniqueColumns: [],
    dependsOn: ["keu_cicilan"],
  },
  {
    table: "keu_cicilan_bayar_batal",
    uniqueColumns: [],
    dependsOn: ["keu_cicilan_bayar"],
  },

  // Lapisan 7 — pembukuan (v21). Kunci TEXT buatan klien, tanpa UNIQUE.
  { table: "keu_akun", uniqueColumns: [], dependsOn: [] },
  { table: "keu_jurnal", uniqueColumns: [], dependsOn: [] },
  {
    table: "keu_jurnal_baris",
    uniqueColumns: [],
    dependsOn: ["keu_jurnal", "keu_akun"],
  },
  // Kasbon (v22): merujuk karyawan dan jurnalnya.
  { table: "keu_pinjaman", uniqueColumns: [], dependsOn: ["master_data"] },
  {
    table: "keu_pinjaman_mutasi",
    uniqueColumns: [],
    dependsOn: ["keu_pinjaman", "keu_jurnal"],
  },
  {
    table: "keu_pinjaman_tunda",
    uniqueColumns: [],
    dependsOn: ["keu_pinjaman"],
  },
  // Tutup buku (v23): potret saldo per tanggal batas.
  { table: "keu_tutup_buku", uniqueColumns: [], dependsOn: ["keu_akun"] },
  // Notifikasi Telegram (v33): pengaturan bot ikut pindah seperti
  // `app_mail_config`; riwayat pesan ikut pindah supaya kejadian yang sudah
  // terkirim tidak dicatat dan dikirim ulang dari database tujuan.
  { table: "app_telegram_setting", uniqueColumns: [], dependsOn: [] },
  { table: "notifikasi_telegram", uniqueColumns: [], dependsOn: [] },
  // v34 — perjalanan driver / surat jalan. Kunci TEXT buatan klien, tanpa UNIQUE.
  { table: "drv_jenis_kendaraan", uniqueColumns: [], dependsOn: [] },
  { table: "drv_kategori_tujuan", uniqueColumns: [], dependsOn: [] },
  {
    table: "drv_kendaraan",
    uniqueColumns: [],
    dependsOn: ["drv_jenis_kendaraan"],
  },
  { table: "drv_lokasi", uniqueColumns: [], dependsOn: [] },
  {
    table: "drv_perjalanan",
    uniqueColumns: [],
    dependsOn: ["master_data", "drv_kendaraan", "drv_kategori_tujuan"],
  },
  {
    table: "drv_muatan",
    uniqueColumns: [],
    dependsOn: ["drv_perjalanan"],
  },
  {
    table: "drv_laporan",
    uniqueColumns: [],
    dependsOn: ["drv_perjalanan", "drv_lokasi"],
  },
  {
    table: "drv_laporan_muatan",
    uniqueColumns: [],
    dependsOn: ["drv_laporan", "drv_muatan"],
  },
  {
    table: "drv_laporan_foto",
    uniqueColumns: [],
    dependsOn: ["drv_laporan"],
  },
  // v35 — pembayaran upah surat jalan, append-only.
  { table: "drv_upah_bayar", uniqueColumns: [], dependsOn: ["master_data"] },
  {
    table: "drv_upah_bayar_baris",
    uniqueColumns: [],
    dependsOn: ["drv_upah_bayar", "drv_perjalanan"],
  },
  // v36 — HRIS fase 1. Organisasi dan kontrak tersinkron; profil dan dokumen
  // khusus cloud, jadi promosi adalah satu-satunya jalan mereka pindah.
  { table: "hr_cabang", uniqueColumns: [], dependsOn: [] },
  { table: "hr_divisi", uniqueColumns: [], dependsOn: [] },
  { table: "hr_divisi_nama", uniqueColumns: [], dependsOn: ["hr_divisi"] },
  { table: "hr_jabatan", uniqueColumns: [], dependsOn: [] },
  { table: "hr_kontrak", uniqueColumns: [], dependsOn: ["master_data"] },
  { table: "hr_profil", uniqueColumns: [], dependsOn: ["master_data"] },
  { table: "hr_dokumen_jenis", uniqueColumns: [], dependsOn: [] },
  {
    table: "hr_dokumen",
    uniqueColumns: [],
    dependsOn: ["master_data", "hr_dokumen_jenis"],
  },
  { table: "hr_dokumen_berkas", uniqueColumns: [], dependsOn: ["hr_dokumen"] },
  // v37 — HRIS fase 2. Lampiran khusus cloud, jadi promosi adalah satu-satunya
  // jalan ia pindah.
  { table: "hr_jenis_pengajuan", uniqueColumns: [], dependsOn: [] },
  {
    table: "hr_pengajuan",
    uniqueColumns: [],
    dependsOn: ["master_data", "hr_jenis_pengajuan"],
  },
  {
    table: "hr_pengajuan_keputusan",
    uniqueColumns: [],
    dependsOn: ["hr_pengajuan"],
  },
  {
    table: "hr_cuti_penyesuaian",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },
  {
    table: "hr_pengajuan_berkas",
    uniqueColumns: [],
    dependsOn: ["hr_pengajuan"],
  },
  // v39 — pembayaran terpisah reimbursement dan cuti diuangkan, append-only.
  {
    table: "hr_reimburse_bayar",
    uniqueColumns: [],
    dependsOn: ["master_data"],
  },
  {
    table: "hr_reimburse_bayar_baris",
    uniqueColumns: [],
    dependsOn: ["hr_reimburse_bayar"],
  },
  // v40 — SP dan karyawan keluar. Khusus cloud, jadi promosi adalah
  // satu-satunya jalan mereka pindah.
  { table: "hr_sp", uniqueColumns: [], dependsOn: ["master_data"] },
  { table: "hr_keluar_alasan", uniqueColumns: [], dependsOn: [] },
  {
    table: "hr_keluar",
    uniqueColumns: [],
    dependsOn: ["master_data", "hr_keluar_alasan"],
  },
  { table: "hr_keluar_rincian", uniqueColumns: [], dependsOn: ["hr_keluar"] },
  // v41 — penilaian kinerja, tersinkron semua.
  { table: "hr_kinerja_template", uniqueColumns: [], dependsOn: [] },
  {
    table: "hr_kinerja_aspek",
    uniqueColumns: [],
    dependsOn: ["hr_kinerja_template"],
  },
  {
    table: "hr_kinerja_jabatan",
    uniqueColumns: [],
    dependsOn: ["hr_jabatan", "hr_kinerja_template"],
  },
  {
    table: "hr_kinerja_penilaian",
    uniqueColumns: [],
    dependsOn: ["master_data", "hr_kinerja_template"],
  },
  {
    table: "hr_kinerja_nilai",
    uniqueColumns: [],
    dependsOn: ["hr_kinerja_penilaian"],
  },
  {
    table: "hr_kinerja_keputusan",
    uniqueColumns: [],
    dependsOn: ["hr_kinerja_penilaian"],
  },
  // v42 — rekrutmen dan pelatihan. Khusus cloud, jadi promosi adalah
  // satu-satunya jalan mereka pindah.
  { table: "hr_lowongan", uniqueColumns: [], dependsOn: [] },
  { table: "hr_pelamar", uniqueColumns: [], dependsOn: ["hr_lowongan"] },
  { table: "hr_pelamar_tahap", uniqueColumns: [], dependsOn: ["hr_pelamar"] },
  { table: "hr_pelamar_berkas", uniqueColumns: [], dependsOn: ["hr_pelamar"] },
  // v43 — pagu dan rencana pelatihan, khusus cloud. Rencana lebih dulu
  // karena `hr_pelatihan.id_rencana` menunjuknya.
  { table: "hr_pelatihan_anggaran", uniqueColumns: [], dependsOn: [] },
  { table: "hr_pelatihan_rencana", uniqueColumns: [], dependsOn: [] },
  {
    table: "hr_pelatihan",
    uniqueColumns: [],
    dependsOn: ["hr_pelatihan_rencana"],
  },
  {
    table: "hr_pelatihan_peserta",
    uniqueColumns: [],
    dependsOn: ["hr_pelatihan", "master_data", "hr_dokumen"],
  },
  // v44 — Pengaturan transfer bank, khusus cloud. Rekening debet dan format
  // menunjuk `app_bank`.
  { table: "app_bank", uniqueColumns: [], dependsOn: [] },
  { table: "app_bank_rekening", uniqueColumns: [], dependsOn: ["app_bank"] },
  { table: "app_bank_format", uniqueColumns: [], dependsOn: ["app_bank"] },
  // Jejak sebelum promosi ikut pindah (T-21). `entity_key` operator/role tetap
  // menunjuk id lama bila id itu dipetakan ulang.
  {
    table: "jejak_mutasi",
    autoIncrementPk: "id",
    uniqueColumns: [],
    dependsOn: [],
  },
];

/**
 * Tabel yang SENGAJA tidak ikut dipromosikan.
 *
 * Semuanya adalah keadaan sementara milik perangkat atau server tujuan, bukan
 * data perusahaan. Menyalinnya justru merusak: sesi yang dipindahkan tidak
 * pernah cocok dengan token di sisi lain, dan penghitung sinkronisasi yang
 * ditimpa membuat perangkat lain melewatkan perubahan.
 */
export const PROMOTION_EXCLUDED_TABLES: readonly string[] = [
  "schema_migration",
  "app_session",
  "auth_login_rate_limit",
  "app_bootstrap_state",
  "sync_change_log",
  "sync_changelog",
  "sync_operation_receipt",
  "sync_pulse",
  "role_permission_audit",
  // Mode Database Lokal tidak melapor perangkat (`perangkat::tegakkan`), dan
  // pencabutan di server lama tidak berlaku untuk server tujuan.
  "perangkat_terdaftar",
];

export interface UniqueCollision {
  readonly table: string;
  readonly column: string;
  readonly value: string;
  readonly sourceKey: string;
  readonly destinationKey: string;
}

type Row = Record<string, unknown>;

function rowKey(spec: PromotionTable, row: Row): string {
  const pk = spec.autoIncrementPk;
  return pk ? String(row[pk] ?? "") : JSON.stringify(row);
}

/**
 * Cari nilai UNIQUE yang sudah dipakai baris LAIN di tujuan.
 *
 * Nilai yang sama pada baris dengan kunci yang sama bukan tabrakan — itu baris
 * yang sama, dan promosi yang dijalankan ulang harus aman. Yang berbahaya
 * adalah nilai sama dengan kunci berbeda: dua orang berbeda memakai satu kode
 * karyawan.
 */
export function detectUniqueCollisions(
  spec: PromotionTable,
  sourceRows: readonly Row[],
  destinationRows: readonly Row[],
): UniqueCollision[] {
  const collisions: UniqueCollision[] = [];

  for (const column of spec.uniqueColumns) {
    const taken = new Map<string, string>();
    for (const row of destinationRows) {
      const value = row[column];
      if (value === null || value === undefined || value === "") continue;
      taken.set(String(value), rowKey(spec, row));
    }

    for (const row of sourceRows) {
      const value = row[column];
      if (value === null || value === undefined || value === "") continue;
      const existing = taken.get(String(value));
      if (existing === undefined) continue;

      const sourceKey = rowKey(spec, row);
      if (existing === sourceKey) continue;

      collisions.push({
        table: spec.table,
        column,
        value: String(value),
        sourceKey,
        destinationKey: existing,
      });
    }
  }

  return collisions;
}

/**
 * Petakan ulang kunci utama AUTOINCREMENT ke rentang yang belum terpakai.
 *
 * Baris yang id-nya belum dipakai tujuan dipertahankan apa adanya, supaya
 * rujukan yang sudah benar tidak diguncang tanpa perlu. Sisanya diberi id baru
 * di atas nilai tertinggi tujuan.
 */
export function planIdRemap(
  spec: PromotionTable,
  sourceRows: readonly Row[],
  destinationRows: readonly Row[],
): Map<number, number> {
  const remap = new Map<number, number>();
  const pk = spec.autoIncrementPk;
  if (!pk) return remap;

  const used = new Set<number>();
  let highest = 0;
  for (const row of destinationRows) {
    const id = Number(row[pk]);
    if (!Number.isFinite(id)) continue;
    used.add(id);
    if (id > highest) highest = id;
  }

  for (const row of sourceRows) {
    const id = Number(row[pk]);
    if (!Number.isFinite(id)) continue;
    if (!used.has(id)) {
      used.add(id);
      continue;
    }
    highest += 1;
    remap.set(id, highest);
    used.add(highest);
  }

  return remap;
}

/**
 * Pastikan setiap tabel muncul setelah tabel yang dirujuknya.
 *
 * Dijalankan sebagai pemeriksaan, bukan sekadar diyakini: menyalin
 * `master_operator` sebelum `app_role` akan gagal dengan pelanggaran foreign
 * key di tengah transaksi, setelah sebagian data sudah berpindah.
 */
export function assertPromotionOrder(
  plan: readonly PromotionTable[] = PROMOTION_PLAN,
): void {
  const seen = new Set<string>();
  for (const spec of plan) {
    for (const dependency of spec.dependsOn) {
      if (!seen.has(dependency)) {
        throw new Error(
          `Urutan promosi salah: '${spec.table}' disalin sebelum '${dependency}' yang dirujuknya.`,
        );
      }
    }
    seen.add(spec.table);
  }
}
