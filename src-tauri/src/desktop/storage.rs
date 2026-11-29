use std::{path::Path, time::SystemTime};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use super::models::{CommandError, OfflineCredential};
use super::payroll_seed;

const DATABASE_NAME: &str = "desktop-security.db";

pub(crate) fn database(path: &Path) -> Result<Connection, CommandError> {
    let connection =
        Connection::open(path.join(DATABASE_NAME)).map_err(|_| CommandError::internal())?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000; PRAGMA temp_store = MEMORY; PRAGMA cache_size = -64000;",
        )
        .map_err(|_| CommandError::internal())?;
    Ok(connection)
}

pub fn now_epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

pub fn normalize_identifier(value: &str) -> String {
    value.trim().to_lowercase()
}

pub fn get_or_create_device_id(path: &Path) -> Result<String, CommandError> {
    let connection = database(path)?;
    if let Some(existing) = connection
        .query_row(
            "SELECT device_id FROM desktop_device_identity WHERE singleton_id = 1;",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?
    {
        let valid = existing.len() == 71
            && existing.starts_with("device-")
            && existing[7..].bytes().all(|byte| byte.is_ascii_hexdigit());
        if valid {
            return Ok(existing);
        }
    }
    let mut random = [0_u8; 32];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut random);
    let generated = format!("device-{}", hex::encode(random));
    random.zeroize();
    connection
        .execute(
            "INSERT INTO desktop_device_identity (singleton_id, device_id, created_at) VALUES (1, ?, ?) ON CONFLICT(singleton_id) DO UPDATE SET device_id = excluded.device_id, created_at = excluded.created_at;",
            params![generated, now_epoch_seconds()],
        )
        .map_err(|_| CommandError::internal())?;
    Ok(generated)
}

fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    alter_sql: &str,
) -> Result<(), String> {
    let exists = connection
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?);"),
            [column],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|_| format!("Skema tabel {table} tidak dapat diperiksa."))?;
    if !exists {
        connection
            .execute(alter_sql, [])
            .map_err(|_| format!("Kolom {table}.{column} tidak dapat dimigrasikan."))?;
    }
    Ok(())
}

/// Menanam tarif default payroll dan membersihkan sisa seed versi lama.
///
/// Seed lokal dan seed cloud dulu ditulis terpisah dengan id, kode komponen,
/// dan tarif yang berbeda. Baris lokal ikut terdorong ke cloud lewat backfill
/// outbox sehingga bracket PASAL_17 menjadi dobel, sementara push BPJS selalu
/// gagal karena `component_code` UNIQUE sudah dipakai baris cloud ber-id lain.
/// Sekarang keduanya membaca `payroll_seed`, dan baris lama dihapus sekali.
fn seed_payroll_rate_tables(connection: &Connection) -> Result<(), String> {
    let legacy_ids = payroll_seed::LEGACY_RATE_IDS
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(", ");
    connection
        .execute_batch(&format!(
            r#"
      DELETE FROM tax_rules WHERE id IN ({legacy_ids});
      DELETE FROM bpjs_rules WHERE id IN ({legacy_ids});
      DELETE FROM overtime_tier_rules WHERE id IN ({legacy_ids});
      DELETE FROM desktop_entity_revision
        WHERE domain = 'payroll' AND entity_key IN ({legacy_ids});
      DELETE FROM desktop_sync_outbox
        WHERE domain = 'payroll' AND entity_key IN ({legacy_ids});
      "#
        ))
        .map_err(|_| "Seed tarif payroll lama tidak dapat dibersihkan.".to_owned())?;

    connection
        .execute_batch(payroll_seed::OVERTIME_TIER_RULES_SEED_SQL)
        .and_then(|_| payroll_seed::seed_tarif_lokal(connection))
        .map_err(|_| "Tarif default payroll tidak dapat disiapkan.".to_owned())?;
    Ok(())
}

/// Definisi indeks dan trigger milik sebuah tabel, dibaca sebelum tabelnya
/// dibangun ulang: DROP TABLE ikut membuang keduanya. Di cloud trigger
/// `trg_sync_append_*` yang mengisi `sync_append_log`; tanpanya perangkat
/// tidak pernah menerima baris baru tabel append-only.
pub(crate) fn definisi_turunan(connection: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare(
            "SELECT sql FROM sqlite_master
             WHERE tbl_name = ? AND type IN ('index', 'trigger') AND sql IS NOT NULL
             ORDER BY type, name;",
        )
        .map_err(|_| format!("Indeks {table} tidak dapat dibaca."))?;
    let rows = statement
        .query_map(params![table], |row| row.get::<_, String>(0))
        .map_err(|_| format!("Indeks {table} tidak dapat dibaca."))?;
    rows.collect::<Result<_, _>>()
        .map_err(|_| format!("Indeks {table} tidak dapat dibaca."))
}

/// v28: `Inventaris` (jurnal pengadaan dan servis), lalu v31: `Cicilan`, masuk
/// CHECK `keu_jurnal.sumber`. Tanpa bangun ulang ini jurnal sumber baru dari
/// cloud menggagalkan SELURUH snapshot lokal. Indeks dipasang ulang dari definisi
/// lamanya SETELAH baris disalin. Idempoten lewat teks DDL-nya. Cerminan
/// `TursoClient::ensure_journal_source_values` dan blok v28 `db-migrations.ts`.
fn ensure_journal_source_values(connection: &Connection) -> Result<(), String> {
    let existing: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'keu_jurnal';",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "Skema keu_jurnal tidak dapat diperiksa.".to_string())?;
    let Some(existing) = existing else {
        return Ok(());
    };
    if existing.contains("'Reimburse'") {
        return Ok(());
    }

    let turunan = definisi_turunan(connection, "keu_jurnal")?
        .into_iter()
        .map(|sql| format!("{sql};"))
        .collect::<Vec<_>>()
        .join("\n");
    const KOLOM: &str = "id_jurnal, tanggal, seri, nomor_urut, nomor, keterangan, sumber, \
        id_sumber, id_jurnal_batal, dibuat_oleh, created_at";
    let script = format!(
        "BEGIN;
        DROP TABLE IF EXISTS keu_jurnal__rebuild;
        CREATE TABLE keu_jurnal__rebuild (
          id_jurnal TEXT PRIMARY KEY,
          tanggal TEXT NOT NULL,
          seri TEXT NOT NULL,
          nomor_urut INTEGER NOT NULL CHECK (nomor_urut > 0),
          nomor TEXT NOT NULL,
          keterangan TEXT NOT NULL,
          sumber TEXT NOT NULL CHECK (sumber IN ('Manual', 'Kasbon', 'Payroll', 'Inventaris', 'Cicilan', 'Reimburse', 'Pembatalan')),
          id_sumber TEXT,
          id_jurnal_batal TEXT,
          dibuat_oleh TEXT NOT NULL,
          created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        INSERT INTO keu_jurnal__rebuild ({KOLOM}) SELECT {KOLOM} FROM keu_jurnal;
        DROP TABLE keu_jurnal;
        ALTER TABLE keu_jurnal__rebuild RENAME TO keu_jurnal;
        {turunan}
        COMMIT;"
    );
    connection
        .execute_batch(&script)
        .map_err(|_| "Tabel keu_jurnal tidak dapat dibangun ulang.".to_string())?;
    Ok(())
}

/// v47: periode kinerja `Rentang Tanggal` masuk CHECK `periode_jenis`. DDL lama
/// disalin apa adanya dan hanya daftarnya yang diperluas (pola
/// `ensure_import_manual_source` di cloud), supaya kolom hasil ALTER ikut.
pub(crate) const PERIODE_KINERJA_LAMA: &str = "'Semester', 'Tahunan')";
pub(crate) const PERIODE_KINERJA_BARU: &str = "'Semester', 'Tahunan', 'Rentang Tanggal')";

fn ensure_periode_kinerja_values(connection: &Connection) -> Result<(), String> {
    let ddl: Option<String> = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'hr_kinerja_penilaian';",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "Skema hr_kinerja_penilaian tidak dapat diperiksa.".to_string())?;
    let Some(ddl) = ddl.filter(|ddl| ddl.contains(PERIODE_KINERJA_LAMA)) else {
        return Ok(());
    };
    let turunan = definisi_turunan(connection, "hr_kinerja_penilaian")?
        .into_iter()
        .map(|sql| format!("{sql};"))
        .collect::<Vec<_>>()
        .join("\n");
    let baru = ddl
        .replacen("hr_kinerja_penilaian", "hr_kinerja_penilaian__rebuild", 1)
        .replacen(PERIODE_KINERJA_LAMA, PERIODE_KINERJA_BARU, 1);
    let script = format!(
        "BEGIN;
        DROP TABLE IF EXISTS hr_kinerja_penilaian__rebuild;
        {baru};
        INSERT INTO hr_kinerja_penilaian__rebuild SELECT * FROM hr_kinerja_penilaian;
        DROP TABLE hr_kinerja_penilaian;
        ALTER TABLE hr_kinerja_penilaian__rebuild RENAME TO hr_kinerja_penilaian;
        {turunan}
        COMMIT;"
    );
    connection
        .execute_batch(&script)
        .map_err(|_| "Tabel hr_kinerja_penilaian tidak dapat dibangun ulang.".to_string())?;
    Ok(())
}

pub fn initialize(path: &Path) -> Result<(), String> {
    let connection = database(path).map_err(|error| error.message)?;
    connection
        .execute_batch(
            r#"
      CREATE TABLE IF NOT EXISTS desktop_schema_migration (
        version INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        applied_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_credential_index (
        identity_key TEXT PRIMARY KEY,
        operator_id INTEGER NOT NULL,
        username TEXT NOT NULL,
        kode_operator TEXT NOT NULL,
        role_key TEXT NOT NULL,
        permission_revision INTEGER NOT NULL,
        provisioned_at INTEGER NOT NULL,
        offline_valid_until INTEGER NOT NULL,
        server_origin TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_credential_alias (
        alias TEXT NOT NULL,
        server_origin TEXT NOT NULL,
        identity_key TEXT NOT NULL,
        PRIMARY KEY (alias, server_origin),
        FOREIGN KEY (identity_key) REFERENCES desktop_credential_index(identity_key)
          ON DELETE CASCADE
      );
      CREATE TABLE IF NOT EXISTS desktop_security_audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        operator_id INTEGER,
        event_type TEXT NOT NULL,
        event_at INTEGER NOT NULL,
        detail TEXT
      );
      CREATE TABLE IF NOT EXISTS desktop_login_rate_limit (
        identifier_hash TEXT PRIMARY KEY,
        failed_attempts INTEGER NOT NULL DEFAULT 0,
        locked_until INTEGER,
        last_attempt_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_device_identity (
        singleton_id INTEGER PRIMARY KEY CHECK(singleton_id = 1),
        device_id TEXT UNIQUE NOT NULL,
        created_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS master_data (
        id_unik TEXT PRIMARY KEY,
        kode_karyawan TEXT UNIQUE,
        nama TEXT NOT NULL,
        divisi TEXT NOT NULL,
        jabatan_status TEXT,
        no_hp TEXT,
        lp TEXT,
        id_shift INTEGER NOT NULL,
        status_aktif TEXT DEFAULT 'Aktif',
        tanggal_daftar TEXT,
        catatan TEXT,
        token_absensi TEXT UNIQUE,
        qr_code TEXT,
        status_qr TEXT DEFAULT 'Belum',
        jenis_personil TEXT,
        tanggal_mulai_aktif TEXT,
        tanggal_selesai_aktif TEXT,
        status_backup TEXT DEFAULT 'NORMAL',
        id_cabang TEXT,
        id_divisi TEXT,
        id_jabatan TEXT,
        id_atasan TEXT,
        id_keluar TEXT,
        created_at TEXT
      );
      CREATE TABLE IF NOT EXISTS id_card (
        id_card_id INTEGER PRIMARY KEY AUTOINCREMENT,
        id_unik TEXT UNIQUE NOT NULL,
        nama TEXT NOT NULL,
        divisi TEXT NOT NULL,
        idcard_status TEXT DEFAULT 'Belum',
        idcard_pdf_url TEXT,
        idcard_last_generate TEXT,
        idcard_catatan TEXT,
        tanggal_generate TEXT,
        link_qr_png TEXT,
        FOREIGN KEY (id_unik) REFERENCES master_data(id_unik) ON DELETE CASCADE
      );
      CREATE TABLE IF NOT EXISTS tbl_shift (
        id_shift INTEGER PRIMARY KEY,
        kode_shift INTEGER UNIQUE NOT NULL,
        nama_shift TEXT NOT NULL,
        jam_masuk TEXT NOT NULL,
        jam_pulang TEXT NOT NULL,
        awal_absen_menit INTEGER DEFAULT 120,
        batas_masuk_menit INTEGER DEFAULT 60,
        toleransi_masuk_menit INTEGER DEFAULT 0,
        jam_kerja_normal_menit INTEGER NOT NULL,
        istirahat_menit INTEGER DEFAULT 60,
        batas_pulang_menit INTEGER DEFAULT 240,
        offset_istirahat_mulai INTEGER DEFAULT 240,
        offset_generate_alfa INTEGER DEFAULT 180,
        buffer_shift_malam_menit INTEGER DEFAULT 120,
        izinkan_multi_sesi INTEGER DEFAULT 0,
        shift_lanjutan_id INTEGER DEFAULT 0,
        hari_kerja TEXT DEFAULT '1,2,3,4,5,6,7'
      );

      CREATE TABLE IF NOT EXISTS setting_gex_system (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS log_scan (
        id_log INTEGER PRIMARY KEY AUTOINCREMENT,
        timestamp_scan TEXT NOT NULL,
        tanggal_kerja TEXT NOT NULL,
        jam_scan TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        nama TEXT NOT NULL,
        divisi TEXT NOT NULL,
        jenis_scan TEXT NOT NULL,
        status_proses TEXT NOT NULL,
        sumber_data TEXT NOT NULL,
        catatan_sistem TEXT,
        keterangan TEXT,
        menit_terlambat INTEGER DEFAULT 0,
        menit_datang_awal INTEGER DEFAULT 0,
        id_referensi TEXT,
        kode_operator TEXT
      );
      CREATE TABLE IF NOT EXISTS absensi_harian (
        id_absensi INTEGER PRIMARY KEY AUTOINCREMENT,
        tanggal TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        nama TEXT NOT NULL,
        kelas_divisi TEXT NOT NULL,
        jam_masuk TEXT,
        jam_pulang TEXT,
        status_kehadiran TEXT NOT NULL,
        status_absen TEXT NOT NULL,
        keterangan TEXT,
        sumber TEXT NOT NULL,
        update_terakhir TEXT NOT NULL,
        menit_terlambat INTEGER DEFAULT 0,
        menit_datang_awal INTEGER DEFAULT 0,
        jam_kerja INTEGER DEFAULT 0,
        lembur INTEGER DEFAULT 0,
        jam_kerja_kurang INTEGER DEFAULT 0,
        id_shift INTEGER NOT NULL,
        bulan TEXT NOT NULL,
        tahun INTEGER NOT NULL,
        id_sesi TEXT UNIQUE NOT NULL,
        mode_tugas TEXT DEFAULT 'NORMAL',
        id_backup TEXT,
        id_karyawan_asal TEXT,
        tanggal_tugas TEXT
      );
      CREATE TABLE IF NOT EXISTS backup_karyawan (
        id_backup TEXT PRIMARY KEY,
        tanggal_tugas TEXT NOT NULL,
        id_karyawan_asal TEXT NOT NULL,
        nama_karyawan_asal TEXT NOT NULL,
        divisi_asal TEXT NOT NULL,
        id_shift_asal INTEGER NOT NULL,
        id_karyawan_pengganti TEXT NOT NULL,
        nama_karyawan_pengganti TEXT NOT NULL,
        divisi_pengganti TEXT NOT NULL,
        id_shift_normal_pengganti INTEGER NOT NULL,
        id_shift_backup INTEGER NOT NULL,
        alasan_backup TEXT,
        status_tugas TEXT DEFAULT 'Aktif',
        kode_operator TEXT NOT NULL,
        waktu_input TEXT NOT NULL,
        catatan TEXT,
        waktu_dibatalkan TEXT,
        operator_pembatalan TEXT
      );
      CREATE TABLE IF NOT EXISTS koreksi_admin (
        id_koreksi INTEGER PRIMARY KEY AUTOINCREMENT,
        id_referensi TEXT UNIQUE NOT NULL,
        tanggal TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        nama TEXT NOT NULL,
        divisi TEXT NOT NULL,
        jenis_koreksi TEXT NOT NULL,
        jam_koreksi TEXT,
        keterangan_admin TEXT,
        status_proses TEXT DEFAULT 'Sudah Diproses',
        timestamp TEXT NOT NULL,
        kode_operator TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS audit_absensi (
        id_audit INTEGER PRIMARY KEY AUTOINCREMENT,
        waktu TEXT NOT NULL,
        jenis TEXT NOT NULL,
        tanggal TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        nama TEXT NOT NULL,
        baris_referensi TEXT,
        detail TEXT NOT NULL,
        status TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS tbl_hari_libur (
        id_libur INTEGER PRIMARY KEY AUTOINCREMENT,
        tanggal TEXT UNIQUE NOT NULL,
        nama_libur TEXT NOT NULL,
        jenis_libur TEXT DEFAULT 'Libur Nasional',
        keterangan TEXT,
        status_aktif INTEGER DEFAULT 1
      );
      CREATE INDEX IF NOT EXISTS idx_local_hari_libur_tanggal
        ON tbl_hari_libur(tanggal, status_aktif);
      -- Whitelist Shift/Divisi yang tetap boleh scan pada hari libur.
      -- Cakupan memakai `kode_shift` (UNIQUE, ikut sync) dan NAMA divisi,
      -- BUKAN `id_shift` yang AUTOINCREMENT-nya berbeda tiap perangkat.
      -- PK TEXT dibuat klien; tidak ada UNIQUE pada (scope_type, scope_value)
      -- supaya dua perangkat offline yang mendaftarkan cakupan sama tidak
      -- membuat push sync gagal permanen — duplikat harmless karena
      -- penilaiannya OR, dan dicegah di lapisan aplikasi dengan pesan ramah.
      CREATE TABLE IF NOT EXISTS hari_libur_whitelist (
        id TEXT PRIMARY KEY,
        scope_type TEXT NOT NULL CHECK (scope_type IN ('SHIFT', 'DIVISI')),
        scope_value TEXT NOT NULL,
        tanggal_libur TEXT,
        keterangan TEXT,
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_local_hari_libur_whitelist_scope
        ON hari_libur_whitelist(scope_type, scope_value, status_aktif);
      CREATE INDEX IF NOT EXISTS idx_local_hari_libur_whitelist_tanggal
        ON hari_libur_whitelist(tanggal_libur, status_aktif);
      CREATE TABLE IF NOT EXISTS absensi_foto (
        id_foto TEXT PRIMARY KEY,
        id_sesi TEXT,
        tanggal_kerja TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        nama TEXT NOT NULL,
        divisi TEXT,
        jenis_scan TEXT NOT NULL,
        timestamp_scan TEXT NOT NULL,
        sumber_data TEXT NOT NULL DEFAULT 'Scanner',
        kode_operator TEXT,
        ip_perangkat TEXT,
        client_id TEXT,
        foto_mime TEXT NOT NULL DEFAULT 'image/jpeg',
        foto_base64 TEXT NOT NULL,
        created_at TEXT NOT NULL,
        wajah_vonis TEXT,
        wajah_skor REAL
      );
      CREATE INDEX IF NOT EXISTS idx_local_absensi_foto_tanggal
        ON absensi_foto(tanggal_kerja, timestamp_scan DESC);
      CREATE INDEX IF NOT EXISTS idx_local_absensi_foto_sesi
        ON absensi_foto(id_sesi);
      CREATE TABLE IF NOT EXISTS desktop_client_identity (
        server_origin TEXT PRIMARY KEY,
        client_id TEXT UNIQUE NOT NULL,
        created_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_sync_outbox (
        event_id TEXT PRIMARY KEY,
        client_id TEXT NOT NULL,
        domain TEXT NOT NULL,
        operation TEXT NOT NULL,
        entity_key TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        base_revision INTEGER,
        status TEXT NOT NULL DEFAULT 'pending'
          CHECK(status IN ('pending', 'synced', 'failed', 'conflict')),
        attempt_count INTEGER NOT NULL DEFAULT 0,
        next_retry_at INTEGER,
        last_error TEXT,
        server_revision INTEGER,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_sync_cursor (
        domain TEXT PRIMARY KEY,
        last_revision INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL
      );
      -- Nilai `sync_pulse` cloud per tabel yang terakhir berhasil diterapkan.
      -- Dipakai pull inkremental untuk hanya menarik tabel yang benar-benar basi.
      CREATE TABLE IF NOT EXISTS desktop_sync_table_cursor (
        table_name TEXT PRIMARY KEY,
        remote_revision INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS desktop_sync_conflict (
        event_id TEXT PRIMARY KEY,
        domain TEXT NOT NULL,
        entity_key TEXT NOT NULL,
        local_payload_json TEXT NOT NULL,
        server_payload_json TEXT,
        reason TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        resolved_at INTEGER,
        FOREIGN KEY (event_id) REFERENCES desktop_sync_outbox(event_id)
      );
      CREATE TABLE IF NOT EXISTS desktop_entity_revision (
        domain TEXT NOT NULL,
        entity_key TEXT NOT NULL,
        server_revision INTEGER NOT NULL,
        payload_hash TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (domain, entity_key)
      );
      CREATE TABLE IF NOT EXISTS import_offline (
        id_import INTEGER PRIMARY KEY,
        event_key TEXT UNIQUE NOT NULL,
        timestamp_input TEXT NOT NULL,
        tanggal TEXT NOT NULL,
        id_unik TEXT NOT NULL,
        nama TEXT,
        divisi TEXT,
        jam_masuk TEXT,
        jam_pulang TEXT,
        status_kehadiran TEXT,
        status_absen TEXT,
        keterangan TEXT,
        status_proses TEXT NOT NULL DEFAULT 'Belum Diproses',
        diproses_pada TEXT,
        pesan_error TEXT,
        kode_operator TEXT
      );
      CREATE TABLE IF NOT EXISTS company_profile (
        id TEXT PRIMARY KEY DEFAULT 'default_company',
        company_name TEXT NOT NULL DEFAULT 'YOUR COMPANY',
        branch_name TEXT,
        logo_url TEXT,
        signature_url TEXT,
        address TEXT,
        phone TEXT,
        email TEXT,
        website TEXT,
        leader_name TEXT,
        leader_title TEXT,
        leader_nip TEXT,
        card_terms TEXT,
        timezone TEXT DEFAULT 'Asia/Jakarta',
        updated_at TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS id_card_template (
        id TEXT PRIMARY KEY DEFAULT 'default_template',
        name TEXT NOT NULL DEFAULT 'Default ID Card Template',
        orientation TEXT NOT NULL DEFAULT 'landscape',
        front_bg_url TEXT,
        back_bg_url TEXT,
        elements_json TEXT NOT NULL,
        is_active INTEGER NOT NULL DEFAULT 1,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
      );
      CREATE INDEX IF NOT EXISTS idx_local_log_scan_employee_date
        ON log_scan(id_karyawan, tanggal_kerja);
      CREATE INDEX IF NOT EXISTS idx_local_log_scan_tanggal
        ON log_scan(tanggal_kerja);
      CREATE INDEX IF NOT EXISTS idx_local_attendance_employee_date
        ON absensi_harian(id_karyawan, tanggal);
      CREATE INDEX IF NOT EXISTS idx_local_absensi_tanggal
        ON absensi_harian(tanggal);
      CREATE INDEX IF NOT EXISTS idx_local_backup_tanggal_status
        ON backup_karyawan(tanggal_tugas, status_tugas);
      CREATE INDEX IF NOT EXISTS idx_local_master_data_shift_aktif
        ON master_data(id_shift, status_aktif);
      CREATE INDEX IF NOT EXISTS idx_local_outbox_status_retry
        ON desktop_sync_outbox(status, next_retry_at, created_at);
      CREATE INDEX IF NOT EXISTS idx_local_outbox_domain_entity
        ON desktop_sync_outbox(domain, entity_key, status);
      CREATE INDEX IF NOT EXISTS idx_local_import_status
        ON import_offline(status_proses, timestamp_input);
      CREATE TABLE IF NOT EXISTS salary_configs (
        id TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        rate_per_hour INTEGER NOT NULL CHECK (rate_per_hour >= 0),
        ptkp_status TEXT NOT NULL DEFAULT 'TK/0'
          CHECK (ptkp_status IN ('TK/0','TK/1','TK/2','TK/3','K/0','K/1','K/2','K/3')),
        effective_date TEXT NOT NULL,
        created_by TEXT NOT NULL,
        created_at TEXT NOT NULL,
        salary_type TEXT NOT NULL DEFAULT 'HOURLY' CHECK (salary_type IN ('HOURLY','FLAT_DAILY')),
        daily_rate INTEGER NOT NULL DEFAULT 0 CHECK (daily_rate >= 0),
        UNIQUE(id_karyawan, effective_date)
      );
      CREATE TABLE IF NOT EXISTS overtime_tier_rules (
        id TEXT PRIMARY KEY,
        rule_type TEXT NOT NULL CHECK (rule_type IN ('HARI_KERJA', 'HARI_LIBUR')),
        tier_order INTEGER NOT NULL,
        hour_start REAL NOT NULL CHECK (hour_start >= 0),
        hour_end REAL,
        multiplier REAL NOT NULL CHECK (multiplier >= 1.0),
        is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
        UNIQUE(rule_type, tier_order)
      );
      CREATE TABLE IF NOT EXISTS payroll_components (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        category TEXT NOT NULL CHECK (category IN ('ALLOWANCE', 'DEDUCTION')),
        calc_type TEXT NOT NULL CHECK (calc_type IN ('FIXED', 'PERCENTAGE')),
        default_value REAL NOT NULL DEFAULT 0 CHECK (default_value >= 0),
        applies_to TEXT NOT NULL DEFAULT 'ALL',
        is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        dasar_bpjs INTEGER NOT NULL DEFAULT 0 CHECK (dasar_bpjs IN (0, 1)),
        basis_persen TEXT NOT NULL DEFAULT 'BASIC' CHECK (basis_persen IN ('BASIC', 'GROSS'))
      );
      CREATE TABLE IF NOT EXISTS tax_rules (
        id TEXT PRIMARY KEY,
        category TEXT NOT NULL CHECK (category IN ('TER_A','TER_B','TER_C','PASAL_17')),
        bracket_min INTEGER NOT NULL,
        bracket_max INTEGER,
        rate_percentage REAL NOT NULL CHECK (rate_percentage >= 0),
        effective_date TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS bpjs_rules (
        id TEXT PRIMARY KEY,
        component_code TEXT NOT NULL UNIQUE,
        component_name TEXT NOT NULL,
        rate_percentage REAL NOT NULL CHECK (rate_percentage >= 0),
        wage_cap INTEGER,
        effective_date TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS payroll_runs (
        id TEXT PRIMARY KEY,
        idempotency_key TEXT NOT NULL UNIQUE,
        period_start TEXT NOT NULL,
        period_end TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'DRAFT'
          CHECK (status IN ('DRAFT','SUBMITTED','REVIEWED','APPROVED','PAID','REJECTED')),
        total_gross_payout INTEGER NOT NULL DEFAULT 0,
        total_net_payout INTEGER NOT NULL DEFAULT 0,
        total_employees INTEGER NOT NULL DEFAULT 0,
        created_by TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS payroll_items (
        id TEXT PRIMARY KEY,
        payroll_run_id TEXT NOT NULL REFERENCES payroll_runs(id) ON DELETE CASCADE,
        id_karyawan TEXT NOT NULL,
        nama_karyawan TEXT NOT NULL,
        divisi TEXT NOT NULL,
        ptkp_status TEXT NOT NULL DEFAULT 'TK/0',
        total_regular_hours REAL NOT NULL,
        total_overtime_hours REAL NOT NULL,
        total_overtime_index REAL NOT NULL,
        total_holiday_hours REAL NOT NULL DEFAULT 0,
        total_holiday_overtime_index REAL NOT NULL DEFAULT 0,
        rate_per_hour INTEGER NOT NULL,
        basic_salary INTEGER NOT NULL CHECK (basic_salary >= 0),
        overtime_salary INTEGER NOT NULL CHECK (overtime_salary >= 0),
        gross_salary INTEGER NOT NULL CHECK (gross_salary >= 0),
        total_allowances INTEGER NOT NULL DEFAULT 0,
        total_deductions INTEGER NOT NULL DEFAULT 0,
        bpjs_employee_total INTEGER NOT NULL DEFAULT 0,
        bpjs_company_total INTEGER NOT NULL DEFAULT 0,
        pph21_amount INTEGER NOT NULL DEFAULT 0,
        net_salary INTEGER NOT NULL CHECK (net_salary >= 0),
        breakdown_snapshot TEXT NOT NULL,
        created_at TEXT NOT NULL,
        salary_type TEXT NOT NULL DEFAULT 'HOURLY' CHECK (salary_type IN ('HOURLY','FLAT_DAILY')),
        daily_rate INTEGER NOT NULL DEFAULT 0 CHECK (daily_rate >= 0),
        days_present INTEGER NOT NULL DEFAULT 0 CHECK (days_present >= 0),
        UNIQUE (payroll_run_id, id_karyawan)
      );
      CREATE TABLE IF NOT EXISTS payroll_audit_logs (
        id TEXT PRIMARY KEY,
        payroll_run_id TEXT NOT NULL REFERENCES payroll_runs(id) ON DELETE CASCADE,
        action TEXT NOT NULL,
        old_status TEXT,
        new_status TEXT NOT NULL,
        performed_by TEXT NOT NULL,
        notes TEXT,
        created_at TEXT NOT NULL
      );
      CREATE INDEX IF NOT EXISTS idx_local_payroll_items_run ON payroll_items(payroll_run_id);
      CREATE INDEX IF NOT EXISTS idx_local_payroll_items_karyawan ON payroll_items(id_karyawan);
      CREATE INDEX IF NOT EXISTS idx_local_payroll_runs_status ON payroll_runs(status, period_start);
      CREATE INDEX IF NOT EXISTS idx_local_salary_configs_karyawan ON salary_configs(id_karyawan, effective_date DESC);
      -- Foto profil personil. Berkunci `master_data.id_unik`.
      -- SENGAJA tabel terpisah, bukan kolom di `master_data`: tabel itu ada di
      -- dalam `SNAPSHOT_TABLES`, sehingga satu kolom foto di sana membuat SETIAP
      -- perangkat mengunduh ulang seluruh foto setiap kali ada satu baris
      -- personil berubah. Pola yang sama dengan `absensi_foto`.
      CREATE TABLE IF NOT EXISTS personil_foto (
        id_unik TEXT PRIMARY KEY,
        foto_mime TEXT NOT NULL DEFAULT 'image/jpeg',
        foto_base64 TEXT NOT NULL,
        updated_at TEXT NOT NULL
      );
      -- Vektor wajah terdaftar untuk verifikasi 1:1 saat scan (v19). Ikut
      -- SNAPSHOT_TABLES supaya terminal offline tetap bisa memeriksa; isinya
      -- int8 base64 (±1,4 KB per orang), bukan foto. DDL WAJIB identik dengan
      -- `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS personil_wajah (
        id_unik TEXT PRIMARY KEY,
        model TEXT NOT NULL,
        vektor TEXT NOT NULL,
        jumlah_sampel INTEGER NOT NULL DEFAULT 1,
        sumber TEXT NOT NULL CHECK (sumber IN ('kamera', 'foto_profil')),
        dibuat_oleh TEXT,
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      -- Inventaris (v20). DDL keempat lapis WAJIB identik: `turso.rs` dan
      -- `db-migrations.ts`. Tidak ada kolom stok: stok dihitung dari mutasi
      -- lewat view `inventory_saldo`, karena kolom stok yang ikut sync ditimpa
      -- siapa terakhir menang saat dua perangkat offline.
      CREATE TABLE IF NOT EXISTS inventory_barang (
        id_barang TEXT PRIMARY KEY,
        kode_barang TEXT NOT NULL,
        nama_barang TEXT NOT NULL,
        kategori TEXT,
        tipe TEXT NOT NULL CHECK (tipe IN ('Aset', 'Habis Pakai')),
        satuan TEXT NOT NULL,
        bisa_expired INTEGER NOT NULL DEFAULT 0 CHECK (bisa_expired IN (0, 1)),
        stok_minimum INTEGER NOT NULL DEFAULT 0 CHECK (stok_minimum >= 0),
        tempat_utama TEXT,
        catatan TEXT,
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        atribut TEXT,
        desimal INTEGER NOT NULL DEFAULT 0 CHECK (desimal IN (0, 1)),
        dihapus_pada TEXT
      );
      -- Append-only. Pembatalan adalah baris kebalikan berid 'batal-' || id_ref.
      CREATE TABLE IF NOT EXISTS inventory_mutasi (
        id_mutasi TEXT PRIMARY KEY,
        id_barang TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Masuk', 'Keluar', 'Pindah')),
        alasan TEXT NOT NULL CHECK (alasan IN (
          'Saldo Awal', 'Pengadaan', 'Hibah', 'Pengembalian',
          'Pemakaian', 'Peminjaman', 'Rusak/Afkir', 'Hilang', 'Kedaluwarsa',
          'Distribusi', 'Perubahan Kondisi',
          'Selisih Opname', 'Pembatalan')),
        tanggal TEXT NOT NULL,
        jumlah INTEGER NOT NULL CHECK (jumlah > 0),
        tempat_asal TEXT,
        kondisi_asal TEXT CHECK (kondisi_asal IN ('Baik', 'Rusak Ringan', 'Rusak Berat')),
        tempat_tujuan TEXT,
        kondisi_tujuan TEXT CHECK (kondisi_tujuan IN ('Baik', 'Rusak Ringan', 'Rusak Berat')),
        id_batch TEXT,
        tanggal_expired TEXT,
        id_ref TEXT,
        penerima_tipe TEXT CHECK (penerima_tipe IN ('Personil', 'Divisi', 'Unit', 'Umum')),
        penerima_id TEXT,
        penerima_nama TEXT,
        keperluan TEXT,
        sumber_dana TEXT,
        nomor_dokumen TEXT,
        harga_satuan INTEGER CHECK (harga_satuan IS NULL OR harga_satuan >= 0),
        catatan TEXT,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_mutasi_barang_tanggal
        ON inventory_mutasi(id_barang, tanggal);
      CREATE INDEX IF NOT EXISTS idx_inventory_mutasi_batch ON inventory_mutasi(id_batch);
      CREATE INDEX IF NOT EXISTS idx_inventory_mutasi_ref ON inventory_mutasi(id_ref);
      -- Satu-satunya rumus stok. `CREATE VIEW IF NOT EXISTS` tidak pernah
      -- memperbarui view lama: mengubah rumusnya berarti DROP VIEW lalu buat
      -- ulang, di keempat lapis sekaligus.
      CREATE VIEW IF NOT EXISTS inventory_saldo AS
        SELECT id_barang, MIN(tempat) AS tempat, kondisi, id_batch, SUM(delta) AS saldo
        FROM (
          SELECT id_barang, tempat_tujuan AS tempat, kondisi_tujuan AS kondisi, id_batch, jumlah AS delta
            FROM inventory_mutasi WHERE tempat_tujuan IS NOT NULL
          UNION ALL
          SELECT id_barang, tempat_asal, kondisi_asal, id_batch, -jumlah
            FROM inventory_mutasi WHERE tempat_asal IS NOT NULL
        )
        GROUP BY id_barang, LOWER(tempat), kondisi, id_batch;
      -- Registri aset per unit. Hanya identitas: `id_unit` = id_mutasi baris
      -- Masuk pembukanya, sehingga unit adalah batch berjumlah 1 dan
      -- tempat/kondisinya diturunkan dari mutasi. Tanpa UNIQUE selain PK.
      CREATE TABLE IF NOT EXISTS inventory_unit (
        id_unit TEXT PRIMARY KEY,
        id_barang TEXT NOT NULL,
        kode_unit TEXT NOT NULL,
        nomor_seri TEXT,
        catatan TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_unit_barang ON inventory_unit(id_barang);
      -- Servis aset (v29). Status diturunkan dari tanggal_selesai dan
      -- dibatalkan_pada. DDL WAJIB identik dengan `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS inventory_servis (
        id_servis TEXT PRIMARY KEY,
        id_barang TEXT NOT NULL,
        id_unit TEXT,
        jumlah INTEGER NOT NULL CHECK (jumlah > 0),
        tempat TEXT NOT NULL,
        kondisi_awal TEXT NOT NULL CHECK (kondisi_awal IN ('Baik', 'Rusak Ringan', 'Rusak Berat')),
        tanggal_mulai TEXT NOT NULL,
        penyedia TEXT,
        keluhan TEXT NOT NULL,
        tanggal_selesai TEXT,
        hasil TEXT CHECK (hasil IS NULL OR hasil IN ('Baik', 'Rusak Ringan', 'Rusak Berat', 'Tidak Bisa Diperbaiki')),
        biaya INTEGER CHECK (biaya IS NULL OR biaya >= 0),
        catatan_selesai TEXT,
        dibatalkan_pada TEXT,
        alasan_batal TEXT,
        dibuka_oleh TEXT NOT NULL,
        ditutup_oleh TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_servis_barang ON inventory_servis(id_barang);
      -- Pengajuan pembelian (v30). Status diturunkan dari kolom waktu dan
      -- jumlah yang sudah diterima. DDL WAJIB identik dengan `turso.rs` dan
      -- `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS inventory_pengajuan (
        id_pengajuan TEXT PRIMARY KEY,
        tanggal TEXT NOT NULL,
        seri TEXT NOT NULL,
        nomor_urut INTEGER NOT NULL,
        nomor TEXT NOT NULL,
        keperluan TEXT NOT NULL,
        sumber_dana TEXT,
        catatan TEXT,
        sidik_baris TEXT NOT NULL,
        diajukan_oleh TEXT NOT NULL,
        disetujui_pada TEXT,
        disetujui_oleh TEXT,
        sidik_disetujui TEXT,
        catatan_persetujuan TEXT,
        ditolak_pada TEXT,
        ditolak_oleh TEXT,
        alasan_tolak TEXT,
        dibatalkan_pada TEXT,
        dibatalkan_oleh TEXT,
        alasan_batal TEXT,
        ditutup_pada TEXT,
        ditutup_oleh TEXT,
        alasan_tutup TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        cara_bayar TEXT NOT NULL DEFAULT 'Tunai' CHECK (cara_bayar IN ('Tunai', 'Cicilan'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_pengajuan_tanggal ON inventory_pengajuan(tanggal);
      CREATE TABLE IF NOT EXISTS inventory_pengajuan_baris (
        id_baris TEXT PRIMARY KEY,
        id_pengajuan TEXT NOT NULL,
        urutan INTEGER NOT NULL CHECK (urutan >= 1),
        id_barang TEXT,
        nama_barang TEXT NOT NULL,
        satuan TEXT NOT NULL,
        desimal INTEGER NOT NULL DEFAULT 0 CHECK (desimal IN (0, 1)),
        jumlah INTEGER NOT NULL CHECK (jumlah > 0),
        harga_satuan INTEGER NOT NULL CHECK (harga_satuan >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_pengajuan_baris_induk ON inventory_pengajuan_baris(id_pengajuan);
      CREATE TABLE IF NOT EXISTS inventory_penerimaan (
        id_penerimaan TEXT PRIMARY KEY,
        id_pengajuan TEXT NOT NULL,
        tanggal TEXT NOT NULL,
        catatan TEXT,
        jumlah_foto INTEGER NOT NULL CHECK (jumlah_foto BETWEEN 1 AND 5),
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_penerimaan_pengajuan ON inventory_penerimaan(id_pengajuan);
      -- Di luar snapshot, pola `absensi_foto`: didorong lewat outbox, ditarik
      -- saat dibuka.
      CREATE TABLE IF NOT EXISTS inventory_penerimaan_foto (
        id_foto TEXT PRIMARY KEY,
        id_penerimaan TEXT NOT NULL,
        urutan INTEGER NOT NULL CHECK (urutan BETWEEN 1 AND 5),
        mime_type TEXT NOT NULL CHECK (mime_type IN ('image/jpeg', 'image/png', 'image/webp')),
        data_base64 TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_inventory_penerimaan_foto_induk ON inventory_penerimaan_foto(id_penerimaan);
      -- Pembelian cicilan (v31, port dari Manajemen Sekolah v65). Kontrak lahir dari pengajuan bercara bayar
      -- Cicilan; status, sisa, dan angsuran ke berapa diturunkan dari jadwal
      -- dan pembayaran. DDL WAJIB identik dengan `turso.rs` dan
      -- `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS keu_cicilan (
        id_cicilan TEXT PRIMARY KEY,
        id_pengajuan TEXT NOT NULL,
        kreditur TEXT NOT NULL,
        nomor_kontrak TEXT,
        uang_muka INTEGER NOT NULL CHECK (uang_muka >= 0),
        pola TEXT NOT NULL CHECK (pola IN ('Berkala', 'Manual')),
        setiap INTEGER,
        satuan TEXT CHECK (satuan IS NULL OR satuan IN ('Hari', 'Minggu', 'Bulan', 'Tahun')),
        id_akun_utang TEXT NOT NULL,
        id_akun_bunga TEXT NOT NULL,
        id_akun_denda TEXT NOT NULL,
        sidik_syarat TEXT NOT NULL,
        total_disetujui INTEGER,
        diaktifkan_pada TEXT,
        disetujui_ulang_pada TEXT,
        disetujui_ulang_oleh TEXT,
        sidik_disetujui_ulang TEXT,
        ditutup_pada TEXT,
        ditutup_oleh TEXT,
        alasan_tutup TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_keu_cicilan_pengajuan ON keu_cicilan(id_pengajuan);
      CREATE TABLE IF NOT EXISTS keu_cicilan_jadwal (
        id_jadwal TEXT PRIMARY KEY,
        id_cicilan TEXT NOT NULL,
        ke INTEGER NOT NULL CHECK (ke >= 0),
        jatuh_tempo TEXT NOT NULL,
        nominal INTEGER NOT NULL CHECK (nominal >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_keu_cicilan_jadwal_induk ON keu_cicilan_jadwal(id_cicilan);
      CREATE TABLE IF NOT EXISTS keu_cicilan_bayar (
        id_bayar TEXT PRIMARY KEY,
        id_cicilan TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Bayar', 'Denda')),
        tanggal TEXT NOT NULL,
        nominal INTEGER NOT NULL CHECK (nominal >= 0),
        potongan INTEGER NOT NULL DEFAULT 0 CHECK (potongan >= 0),
        alasan_potongan TEXT,
        keterangan TEXT,
        referensi TEXT,
        id_akun_bayar TEXT NOT NULL,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_keu_cicilan_bayar_induk ON keu_cicilan_bayar(id_cicilan);
      CREATE TABLE IF NOT EXISTS keu_cicilan_bayar_batal (
        id_bayar TEXT PRIMARY KEY,
        alasan TEXT NOT NULL,
        dibatalkan_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      -- Definisi kolom tambahan barang (v25). Isinya di `inventory_barang.atribut`
      -- (JSON berkunci id_kolom); hapus = nonaktif. DDL WAJIB identik dengan
      -- `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS inventory_kolom (
        id_kolom TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        tipe TEXT NOT NULL CHECK (tipe IN ('Teks', 'Angka')),
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        dihapus_pada TEXT
      );
      -- Akuntansi berpasangan (v21). Saldo TIDAK pernah disimpan: dihitung dari
      -- baris jurnal, karena kolom saldo yang ikut sync ditimpa siapa terakhir
      -- menang. Jurnal append-only; koreksi = jurnal pembalik `batal-<id>`.
      -- Tanpa UNIQUE selain PK dan tanpa FK. DDL WAJIB identik dengan
      -- `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS keu_akun (
        id_akun TEXT PRIMARY KEY,
        kode TEXT NOT NULL,
        nama TEXT NOT NULL,
        kelompok TEXT NOT NULL CHECK (kelompok IN ('Aset', 'Kewajiban', 'Ekuitas', 'Pendapatan', 'Beban')),
        saldo_normal TEXT NOT NULL CHECK (saldo_normal IN ('Debit', 'Kredit')),
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        dihapus_pada TEXT
      );
      CREATE TABLE IF NOT EXISTS keu_jurnal (
        id_jurnal TEXT PRIMARY KEY,
        tanggal TEXT NOT NULL,
        seri TEXT NOT NULL,
        nomor_urut INTEGER NOT NULL CHECK (nomor_urut > 0),
        nomor TEXT NOT NULL,
        keterangan TEXT NOT NULL,
        sumber TEXT NOT NULL CHECK (sumber IN ('Manual', 'Kasbon', 'Payroll', 'Inventaris', 'Cicilan', 'Reimburse', 'Pembatalan')),
        id_sumber TEXT,
        id_jurnal_batal TEXT,
        dibuat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_keu_jurnal_tanggal ON keu_jurnal(tanggal);
      CREATE INDEX IF NOT EXISTS idx_keu_jurnal_seri ON keu_jurnal(seri, nomor_urut);
      CREATE TABLE IF NOT EXISTS keu_jurnal_baris (
        id_baris TEXT PRIMARY KEY,
        id_jurnal TEXT NOT NULL,
        id_akun TEXT NOT NULL,
        debit INTEGER NOT NULL DEFAULT 0 CHECK (debit >= 0),
        kredit INTEGER NOT NULL DEFAULT 0 CHECK (kredit >= 0),
        keterangan TEXT,
        urutan INTEGER NOT NULL DEFAULT 0,
        CHECK ((debit > 0 AND kredit = 0) OR (debit = 0 AND kredit > 0))
      );
      CREATE INDEX IF NOT EXISTS idx_keu_jurnal_baris_jurnal ON keu_jurnal_baris(id_jurnal);
      CREATE INDEX IF NOT EXISTS idx_keu_jurnal_baris_akun ON keu_jurnal_baris(id_akun);
      -- Tutup buku / kunci periode (v23). `diterima_cloud` hanya diisi cloud;
      -- status diubah oleh "buka kembali" dan keputusan bentrokan, barisnya
      -- tidak pernah dihapus. DDL WAJIB identik dengan `turso.rs` dan
      -- `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS keu_tutup_buku (
        id_tutup TEXT PRIMARY KEY,
        sampai_tanggal TEXT NOT NULL,
        dibuat_oleh TEXT NOT NULL,
        kode_perangkat TEXT NOT NULL,
        waktu_perangkat TEXT NOT NULL,
        diterima_cloud TEXT,
        saldo_json TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'Aktif' CHECK (status IN ('Aktif', 'Dibuka', 'Digantikan', 'Menunggu')),
        alasan_buka TEXT,
        dibuka_oleh TEXT,
        dibuka_pada TEXT,
        diputuskan_oleh TEXT,
        diputuskan_pada TEXT,
        catatan_keputusan TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      -- Kasbon karyawan (v22). Sisa TIDAK disimpan: pokok dikurangi angsuran
      -- gaji dan pelunasan tunai. Mutasi append-only, id deterministik untuk
      -- yang bisa dicatat dua perangkat (cair-, batal-, ang-). Tanpa UNIQUE
      -- selain PK. DDL WAJIB identik dengan `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS keu_pinjaman (
        id_pinjaman TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        nama_karyawan TEXT NOT NULL,
        pokok INTEGER NOT NULL CHECK (pokok > 0),
        cicilan INTEGER NOT NULL CHECK (cicilan > 0),
        mulai_potong TEXT NOT NULL,
        keterangan TEXT,
        status TEXT NOT NULL DEFAULT 'Diajukan' CHECK (status IN ('Diajukan', 'Disetujui', 'Ditolak', 'Dibatalkan')),
        tanggal_pengajuan TEXT NOT NULL,
        diajukan_oleh TEXT NOT NULL,
        diputuskan_oleh TEXT,
        tanggal_cair TEXT,
        id_akun_kas TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS keu_pinjaman_mutasi (
        id_mutasi TEXT PRIMARY KEY,
        id_pinjaman TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Pencairan', 'Angsuran Gaji', 'Pelunasan Tunai', 'Pembatalan')),
        jumlah INTEGER NOT NULL CHECK (jumlah > 0),
        tanggal TEXT NOT NULL,
        id_ref TEXT,
        id_jurnal TEXT,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS keu_pinjaman_tunda (
        id_tunda TEXT PRIMARY KEY,
        id_pinjaman TEXT NOT NULL,
        periode TEXT NOT NULL,
        alasan TEXT,
        dibuat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_keu_pinjaman_karyawan ON keu_pinjaman(id_karyawan, status);
      CREATE INDEX IF NOT EXISTS idx_keu_pinjaman_mutasi_pinjaman ON keu_pinjaman_mutasi(id_pinjaman);
      CREATE INDEX IF NOT EXISTS idx_keu_pinjaman_tunda_pinjaman ON keu_pinjaman_tunda(id_pinjaman, periode);
      -- Perjalanan driver / surat jalan (v34). Status TIDAK disimpan: diturunkan
      -- dari `drv_laporan` (append-only). Kendaraan dan driver yang bertugas
      -- diturunkan dari laporan ganti terakhir. Foto di luar snapshot (pola
      -- `absensi_foto`). Tanpa UNIQUE selain PK. DDL WAJIB identik dengan
      -- `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS drv_jenis_kendaraan (
        id_jenis TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        tarif INTEGER NOT NULL DEFAULT 0 CHECK (tarif >= 0),
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS drv_kategori_tujuan (
        id_kategori TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        tarif INTEGER NOT NULL DEFAULT 0 CHECK (tarif >= 0),
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS drv_kendaraan (
        id_kendaraan TEXT PRIMARY KEY,
        id_jenis TEXT NOT NULL,
        identitas TEXT NOT NULL,
        nama TEXT,
        catatan TEXT,
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS drv_lokasi (
        id_lokasi TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Pool', 'Muat', 'Bongkar', 'Lainnya')),
        lat REAL NOT NULL CHECK (lat BETWEEN -90 AND 90),
        lng REAL NOT NULL CHECK (lng BETWEEN -180 AND 180),
        radius_m INTEGER NOT NULL DEFAULT 200 CHECK (radius_m BETWEEN 10 AND 10000),
        status_aktif INTEGER NOT NULL DEFAULT 1 CHECK (status_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS drv_perjalanan (
        id_perjalanan TEXT PRIMARY KEY,
        tanggal TEXT NOT NULL,
        seri TEXT NOT NULL,
        nomor_urut INTEGER NOT NULL CHECK (nomor_urut > 0),
        nomor TEXT NOT NULL,
        id_karyawan TEXT NOT NULL,
        id_kendaraan TEXT NOT NULL,
        id_jenis TEXT NOT NULL,
        id_kategori TEXT NOT NULL,
        tarif_kendaraan INTEGER NOT NULL CHECK (tarif_kendaraan >= 0),
        tarif_tujuan INTEGER NOT NULL CHECK (tarif_tujuan >= 0),
        id_karyawan_upah TEXT,
        catatan TEXT,
        dicetak_pada TEXT,
        dibuat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_drv_perjalanan_tanggal ON drv_perjalanan(tanggal);
      CREATE TABLE IF NOT EXISTS drv_muatan (
        id_muatan TEXT PRIMARY KEY,
        id_perjalanan TEXT NOT NULL,
        urutan INTEGER NOT NULL CHECK (urutan >= 1),
        tempat_muat TEXT NOT NULL,
        tempat_bongkar TEXT,
        nama_barang TEXT NOT NULL,
        jenis_barang TEXT,
        qty INTEGER NOT NULL CHECK (qty > 0),
        satuan TEXT NOT NULL,
        berat_kg_x100 INTEGER CHECK (berat_kg_x100 IS NULL OR berat_kg_x100 >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_drv_muatan_perjalanan ON drv_muatan(id_perjalanan);
      CREATE TABLE IF NOT EXISTS drv_laporan (
        id_laporan TEXT PRIMARY KEY,
        id_perjalanan TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Berangkat', 'Tiba Muat', 'Selesai Muat', 'Tiba Bongkar', 'Selesai Bongkar', 'Kendala', 'Ganti Kendaraan', 'Ganti Driver', 'Disetujui', 'Ditolak', 'Tidak Jalan', 'Dibatalkan', 'Selesai')),
        mode_ganti TEXT CHECK (mode_ganti IS NULL OR mode_ganti IN ('Langsung', 'Darurat', 'Minta Izin')),
        id_ref TEXT,
        jenis_kendala TEXT CHECK (jenis_kendala IS NULL OR jenis_kendala IN ('Macet', 'Kendaraan Rusak', 'Ban', 'Kecelakaan', 'Cuaca', 'Antre Muat/Bongkar', 'Lainnya')),
        terlambat_menit INTEGER CHECK (terlambat_menit IS NULL OR terlambat_menit >= 0),
        id_lokasi TEXT,
        nama_lokasi TEXT,
        lat REAL CHECK (lat IS NULL OR lat BETWEEN -90 AND 90),
        lng REAL CHECK (lng IS NULL OR lng BETWEEN -180 AND 180),
        akurasi_m REAL CHECK (akurasi_m IS NULL OR akurasi_m >= 0),
        waktu_perangkat TEXT NOT NULL,
        waktu_gps TEXT,
        diterima_cloud TEXT,
        id_karyawan TEXT,
        id_karyawan_baru TEXT,
        id_kendaraan_baru TEXT,
        keterangan TEXT,
        foto_sha256 TEXT,
        dilaporkan_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        lokasi_palsu INTEGER CHECK (lokasi_palsu IS NULL OR lokasi_palsu IN (0, 1))
      );
      CREATE INDEX IF NOT EXISTS idx_drv_laporan_perjalanan ON drv_laporan(id_perjalanan, waktu_perangkat);
      CREATE INDEX IF NOT EXISTS idx_drv_laporan_karyawan ON drv_laporan(id_karyawan, waktu_perangkat);
      CREATE TABLE IF NOT EXISTS drv_laporan_muatan (
        id_baris TEXT PRIMARY KEY,
        id_laporan TEXT NOT NULL,
        id_muatan TEXT NOT NULL,
        qty INTEGER NOT NULL CHECK (qty >= 0),
        berat_kg_x100 INTEGER CHECK (berat_kg_x100 IS NULL OR berat_kg_x100 >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_drv_laporan_muatan_laporan ON drv_laporan_muatan(id_laporan);
      CREATE TABLE IF NOT EXISTS drv_laporan_foto (
        id_laporan TEXT PRIMARY KEY,
        mime_type TEXT NOT NULL CHECK (mime_type = 'image/jpeg'),
        data_base64 TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      -- Pembayaran upah surat jalan (v35), append-only. Pembatalan = baris
      -- `Pembatalan` berid `batal-<id_bayar>`. Baris menyalin upah saat dibayar.
      CREATE TABLE IF NOT EXISTS drv_upah_bayar (
        id_bayar TEXT PRIMARY KEY,
        jenis TEXT NOT NULL CHECK (jenis IN ('Bayar', 'Pembatalan')),
        id_ref TEXT,
        id_karyawan TEXT NOT NULL,
        tanggal TEXT NOT NULL,
        total INTEGER NOT NULL CHECK (total >= 0),
        keterangan TEXT,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_drv_upah_bayar_karyawan ON drv_upah_bayar(id_karyawan, tanggal);
      CREATE TABLE IF NOT EXISTS drv_upah_bayar_baris (
        id_baris TEXT PRIMARY KEY,
        id_bayar TEXT NOT NULL,
        id_perjalanan TEXT NOT NULL,
        upah INTEGER NOT NULL CHECK (upah >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_drv_upah_bayar_baris_bayar ON drv_upah_bayar_baris(id_bayar);
      CREATE INDEX IF NOT EXISTS idx_drv_upah_bayar_baris_perjalanan ON drv_upah_bayar_baris(id_perjalanan);
      -- HRIS fase 1 (v36): organisasi dan kontrak. Tidak ada baris yang
      -- dihapus (nonaktif = hapus). Nama divisi lama tercatat di
      -- `hr_divisi_nama` dan dicadangkan. DDL WAJIB identik dengan `turso.rs`
      -- dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS hr_cabang (
        id_cabang TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        alamat TEXT,
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS hr_divisi (
        id_divisi TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS hr_divisi_nama (
        id_nama TEXT PRIMARY KEY,
        id_divisi TEXT NOT NULL,
        nama TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_divisi_nama_divisi ON hr_divisi_nama(id_divisi);
      CREATE TABLE IF NOT EXISTS hr_jabatan (
        id_jabatan TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      -- Append-only. Pembatalan = baris `Pembatalan` berid `batal-<id_kontrak>`.
      CREATE TABLE IF NOT EXISTS hr_kontrak (
        id_kontrak TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('PKWTT', 'PKWT', 'Harian Lepas', 'Magang', 'Pembatalan')),
        id_ref TEXT,
        nomor TEXT,
        tanggal_mulai TEXT NOT NULL,
        tanggal_selesai TEXT,
        percobaan_selesai TEXT,
        catatan TEXT,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_kontrak_karyawan ON hr_kontrak(id_karyawan, tanggal_mulai);
      -- HRIS fase 2 (v37): pengajuan cuti, izin, sakit. Status TIDAK disimpan:
      -- diturunkan dari keputusan append-only yang sidiknya cocok dengan isi
      -- pengajuan. Jatah cuti juga tidak disimpan. Lampiran khusus cloud.
      -- DDL WAJIB identik dengan `turso.rs` dan `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS hr_jenis_pengajuan (
        id_jenis TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        kelompok TEXT NOT NULL CHECK (kelompok IN ('Cuti', 'Izin', 'Sakit', 'Lembur', 'Tukar Shift', 'Dinas Luar', 'Reimburse')),
        izin_pemutus TEXT NOT NULL DEFAULT 'hr.request.decide' CHECK (izin_pemutus IN ('hr.request.decide', 'reimburse.decide')),
        boleh_urgent INTEGER NOT NULL DEFAULT 0 CHECK (boleh_urgent IN (0, 1)),
        potong_jatah INTEGER NOT NULL DEFAULT 0 CHECK (potong_jatah IN (0, 1)),
        dampak_gaji TEXT NOT NULL CHECK (dampak_gaji IN ('Dibayar', 'Potong Gaji', 'Tidak Berpengaruh')),
        maks_hari INTEGER CHECK (maks_hari IS NULL OR maks_hari > 0),
        satuan_maks TEXT NOT NULL DEFAULT 'Hari Kerja' CHECK (satuan_maks IN ('Hari Kerja', 'Hari Kalender')),
        wajib_dokumen INTEGER NOT NULL DEFAULT 0 CHECK (wajib_dokumen IN (0, 1)),
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        batas_bulanan INTEGER,
        CHECK (potong_jatah = 0 OR kelompok = 'Cuti')
      );
      CREATE TABLE IF NOT EXISTS hr_pengajuan (
        id_pengajuan TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        id_jenis TEXT NOT NULL,
        kelompok TEXT NOT NULL CHECK (kelompok IN ('Cuti', 'Izin', 'Sakit', 'Lembur', 'Tukar Shift', 'Dinas Luar', 'Reimburse')),
        potong_jatah INTEGER NOT NULL DEFAULT 0 CHECK (potong_jatah IN (0, 1)),
        dampak_gaji TEXT NOT NULL CHECK (dampak_gaji IN ('Dibayar', 'Potong Gaji', 'Tidak Berpengaruh')),
        tanggal_mulai TEXT NOT NULL,
        tanggal_selesai TEXT NOT NULL,
        setengah_hari INTEGER NOT NULL DEFAULT 0 CHECK (setengah_hari IN (0, 1)),
        alasan TEXT NOT NULL,
        sidik TEXT NOT NULL,
        diajukan_oleh TEXT NOT NULL,
        waktu_perangkat TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        jam_mulai TEXT,
        jam_selesai TEXT,
        id_karyawan_tukar TEXT,
        id_shift_asal INTEGER,
        id_shift_tukar INTEGER,
        nominal INTEGER,
        CHECK (tanggal_selesai >= tanggal_mulai),
        CHECK (setengah_hari = 0 OR (kelompok = 'Izin' AND tanggal_mulai = tanggal_selesai))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_pengajuan_karyawan ON hr_pengajuan(id_karyawan, tanggal_mulai);
      CREATE INDEX IF NOT EXISTS idx_hr_pengajuan_tanggal ON hr_pengajuan(tanggal_mulai, tanggal_selesai);
      -- Append-only. `diterima_cloud` kosong sampai barisnya tertarik dari cloud.
      CREATE TABLE IF NOT EXISTS hr_pengajuan_keputusan (
        id_keputusan TEXT PRIMARY KEY,
        id_pengajuan TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Setujui', 'Tolak', 'Setujui Urgent', 'Diketahui', 'Batal')),
        sidik TEXT NOT NULL,
        alasan TEXT,
        oleh TEXT NOT NULL,
        waktu_perangkat TEXT NOT NULL,
        diterima_cloud TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        nominal_disetujui INTEGER
      );
      CREATE INDEX IF NOT EXISTS idx_hr_pengajuan_keputusan_pengajuan ON hr_pengajuan_keputusan(id_pengajuan);
      -- Append-only. Pembatalan `batal-<id>`, diuangkan `uang:<karyawan>:<periode>`.
      CREATE TABLE IF NOT EXISTS hr_cuti_penyesuaian (
        id_penyesuaian TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        periode TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Saldo Awal', 'Koreksi', 'Diuangkan', 'Pembatalan')),
        id_ref TEXT,
        hari INTEGER NOT NULL,
        nominal INTEGER,
        alasan TEXT NOT NULL,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_cuti_penyesuaian_karyawan ON hr_cuti_penyesuaian(id_karyawan, periode);
      -- HRIS fase 4 (v39): pembayaran terpisah reimbursement dan cuti
      -- diuangkan, append-only. Pembatalan = baris `Pembatalan` berid
      -- `batal-<id_bayar>`. DDL WAJIB identik dengan `turso.rs` dan
      -- `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS hr_reimburse_bayar (
        id_bayar TEXT PRIMARY KEY,
        jenis TEXT NOT NULL CHECK (jenis IN ('Bayar', 'Pembatalan')),
        id_ref TEXT,
        id_karyawan TEXT NOT NULL,
        tanggal TEXT NOT NULL,
        total INTEGER NOT NULL CHECK (total >= 0),
        keterangan TEXT,
        dicatat_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_reimburse_bayar_karyawan ON hr_reimburse_bayar(id_karyawan, tanggal);
      CREATE TABLE IF NOT EXISTS hr_reimburse_bayar_baris (
        id_baris TEXT PRIMARY KEY,
        id_bayar TEXT NOT NULL,
        sumber TEXT NOT NULL CHECK (sumber IN ('Reimburse', 'Cuti Diuangkan')),
        id_klaim TEXT NOT NULL,
        nominal INTEGER NOT NULL CHECK (nominal >= 0)
      );
      CREATE INDEX IF NOT EXISTS idx_hr_reimburse_bayar_baris_bayar ON hr_reimburse_bayar_baris(id_bayar);
      CREATE INDEX IF NOT EXISTS idx_hr_reimburse_bayar_baris_klaim ON hr_reimburse_bayar_baris(id_klaim);
      -- HRIS fase 6 (v41): penilaian kinerja, tersinkron semua (Q-71). Tidak
      -- ada baris yang dihapus kecuali nilai draf; status diturunkan dari
      -- keputusan append-only. DDL WAJIB identik dengan `turso.rs` dan
      -- `db-migrations.ts`.
      CREATE TABLE IF NOT EXISTS hr_kinerja_template (
        id_template TEXT PRIMARY KEY,
        nama TEXT NOT NULL,
        keterangan TEXT,
        is_bawaan INTEGER NOT NULL DEFAULT 0 CHECK (is_bawaan IN (0, 1)),
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        diubah_oleh TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS hr_kinerja_aspek (
        id_aspek TEXT PRIMARY KEY,
        id_template TEXT NOT NULL,
        nama TEXT NOT NULL,
        tipe TEXT NOT NULL CHECK (tipe IN ('Manual', 'Otomatis Disiplin')),
        bobot INTEGER NOT NULL CHECK (bobot BETWEEN 1 AND 100),
        panduan TEXT,
        urutan INTEGER NOT NULL DEFAULT 0,
        is_aktif INTEGER NOT NULL DEFAULT 1 CHECK (is_aktif IN (0, 1)),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_kinerja_aspek_template ON hr_kinerja_aspek(id_template);
      CREATE TABLE IF NOT EXISTS hr_kinerja_jabatan (
        id_jabatan TEXT PRIMARY KEY,
        id_template TEXT,
        diubah_oleh TEXT NOT NULL,
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE TABLE IF NOT EXISTS hr_kinerja_penilaian (
        id_penilaian TEXT PRIMARY KEY,
        id_karyawan TEXT NOT NULL,
        id_ref TEXT,
        alasan_koreksi TEXT,
        periode_jenis TEXT NOT NULL CHECK (periode_jenis IN ('Bulanan', 'Kuartal', 'Semester', 'Tahunan', 'Rentang Tanggal')),
        periode_mulai TEXT NOT NULL,
        periode_selesai TEXT NOT NULL,
        id_template TEXT NOT NULL,
        template_nama TEXT NOT NULL,
        id_jabatan TEXT,
        jabatan_nama TEXT,
        id_penilai TEXT,
        penilai_oleh TEXT NOT NULL,
        catatan TEXT,
        sidik TEXT NOT NULL,
        dibuat_oleh TEXT NOT NULL,
        waktu_perangkat TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        CHECK (periode_selesai >= periode_mulai)
      );
      CREATE INDEX IF NOT EXISTS idx_hr_kinerja_penilaian_karyawan ON hr_kinerja_penilaian(id_karyawan, periode_mulai);
      CREATE INDEX IF NOT EXISTS idx_hr_kinerja_penilaian_ref ON hr_kinerja_penilaian(id_ref);
      CREATE TABLE IF NOT EXISTS hr_kinerja_nilai (
        id_nilai TEXT PRIMARY KEY,
        id_penilaian TEXT NOT NULL,
        id_aspek TEXT NOT NULL,
        aspek_nama TEXT NOT NULL,
        tipe TEXT NOT NULL CHECK (tipe IN ('Manual', 'Otomatis Disiplin')),
        bobot INTEGER NOT NULL CHECK (bobot BETWEEN 1 AND 100),
        urutan INTEGER NOT NULL DEFAULT 0,
        skor INTEGER CHECK (skor IS NULL OR skor BETWEEN 1 AND 5),
        catatan TEXT,
        rincian TEXT
      );
      CREATE INDEX IF NOT EXISTS idx_hr_kinerja_nilai_penilaian ON hr_kinerja_nilai(id_penilaian);
      CREATE TABLE IF NOT EXISTS hr_kinerja_keputusan (
        id_keputusan TEXT PRIMARY KEY,
        id_penilaian TEXT NOT NULL,
        jenis TEXT NOT NULL CHECK (jenis IN ('Ajukan', 'Kembalikan', 'Final', 'Batal')),
        sidik TEXT NOT NULL,
        alasan TEXT,
        nilai_akhir INTEGER CHECK (nilai_akhir IS NULL OR nilai_akhir BETWEEN 0 AND 10000),
        predikat TEXT,
        oleh TEXT NOT NULL,
        waktu_perangkat TEXT NOT NULL,
        diterima_cloud TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
      );
      CREATE INDEX IF NOT EXISTS idx_hr_kinerja_keputusan_penilaian ON hr_kinerja_keputusan(id_penilaian);
      -- Kasbon karyawan (v40). Sisa TIDAK disimpan: pokok dikurangi angsuran
      -- gaji dan pelunasan tunai. Mutasi append-only, id deterministik untuk
      -- yang bisa dicatat dua perangkat (cair-, batal-, ang-). Tanpa UNIQUE
      -- selain PK. DDL WAJIB identik dengan `turso.rs` dan `db-migrations.ts`.
      -- Tarif default payroll di-seed terpisah dari `super::payroll_seed`, satu
      -- sumber bersama dengan seed cloud di `turso.rs`. Jangan tulis ulang di sini.
      INSERT OR IGNORE INTO desktop_schema_migration (version, name, applied_at)
      VALUES (1, 'desktop-security-foundation', unixepoch());
      INSERT OR IGNORE INTO desktop_schema_migration (version, name, applied_at)
      VALUES (2, 'desktop-operational-sync-foundation', unixepoch());
      INSERT OR IGNORE INTO desktop_schema_migration (version, name, applied_at)
      VALUES (3, 'desktop-offline-import-foundation', unixepoch());
      INSERT OR IGNORE INTO desktop_schema_migration (version, name, applied_at)
      VALUES (4, 'desktop-payroll-foundation', unixepoch());
      INSERT OR IGNORE INTO desktop_schema_migration (version, name, applied_at)
      VALUES (5, 'desktop-personnel-photo', unixepoch());
      "#,
        )
        .map_err(|_| "Schema keamanan Desktop tidak dapat diinisialisasi.".to_owned())?;

    seed_payroll_rate_tables(&connection)?;
    super::accounting::seed_akun_bawaan(&connection)
        .map_err(|_| "Bagan akun bawaan tidak dapat disiapkan.".to_owned())?;

    // Vonis verifikasi wajah pada foto bukti (v19). NULL = scan itu tidak
    // diperiksa wajahnya (fitur mati, atau foto lama).
    for (column, sql) in [
        ("wajah_vonis", "ALTER TABLE absensi_foto ADD COLUMN wajah_vonis TEXT;"),
        ("wajah_skor", "ALTER TABLE absensi_foto ADD COLUMN wajah_skor REAL;"),
    ] {
        ensure_column(&connection, "absensi_foto", column, sql)?;
    }

    ensure_column(
        &connection,
        "tbl_shift",
        "izinkan_multi_sesi",
        "ALTER TABLE tbl_shift ADD COLUMN izinkan_multi_sesi INTEGER DEFAULT 0;",
    )?;

    // Pemisahan jam kerja hari libur (v14). Database lokal yang dibuat sebelum
    // versi ini sudah memiliki payroll_items, sehingga CREATE TABLE IF NOT
    // EXISTS di atas tidak akan menambahkan kolomnya — hanya ALTER yang bisa.
    ensure_column(
        &connection,
        "payroll_items",
        "total_holiday_hours",
        "ALTER TABLE payroll_items ADD COLUMN total_holiday_hours REAL NOT NULL DEFAULT 0;",
    )?;
    ensure_column(
        &connection,
        "payroll_items",
        "total_holiday_overtime_index",
        "ALTER TABLE payroll_items ADD COLUMN total_holiday_overtime_index REAL NOT NULL DEFAULT 0;",
    )?;

    // Skema gaji harian tetap (v18). Baris lama otomatis 'HOURLY' lewat
    // DEFAULT, jadi tidak ada backfill: perilaku per jam tetap persis seperti
    // sebelumnya. Kolom yang sama ada di CREATE TABLE di atas, di DDL cloud
    // `turso.rs`, dan di `db-migrations.ts`.
    for (table, column, sql) in [
        (
            "salary_configs",
            "salary_type",
            "ALTER TABLE salary_configs ADD COLUMN salary_type TEXT NOT NULL DEFAULT 'HOURLY' CHECK (salary_type IN ('HOURLY','FLAT_DAILY'));",
        ),
        (
            "salary_configs",
            "daily_rate",
            "ALTER TABLE salary_configs ADD COLUMN daily_rate INTEGER NOT NULL DEFAULT 0 CHECK (daily_rate >= 0);",
        ),
        (
            "payroll_items",
            "salary_type",
            "ALTER TABLE payroll_items ADD COLUMN salary_type TEXT NOT NULL DEFAULT 'HOURLY' CHECK (salary_type IN ('HOURLY','FLAT_DAILY'));",
        ),
        (
            "payroll_items",
            "daily_rate",
            "ALTER TABLE payroll_items ADD COLUMN daily_rate INTEGER NOT NULL DEFAULT 0 CHECK (daily_rate >= 0);",
        ),
        (
            "payroll_items",
            "days_present",
            "ALTER TABLE payroll_items ADD COLUMN days_present INTEGER NOT NULL DEFAULT 0 CHECK (days_present >= 0);",
        ),
    ] {
        ensure_column(&connection, table, column, sql)?;
    }

    // Stempel waktu pembuatan tarif payroll. `turso.rs` sudah memilikinya di
    // CREATE TABLE maupun di daftar ensure_column-nya, sehingga tanpa blok ini
    // tabel yang sama punya bentuk berbeda di perangkat dan di cloud. Nullable
    // karena SQLite menolak ADD COLUMN dengan default non-konstan seperti
    // `datetime('now')` — hanya CREATE TABLE yang mengizinkannya.
    for (table, column, sql) in [
        (
            "tax_rules",
            "created_at",
            "ALTER TABLE tax_rules ADD COLUMN created_at TEXT;",
        ),
        (
            "bpjs_rules",
            "created_at",
            "ALTER TABLE bpjs_rules ADD COLUMN created_at TEXT;",
        ),
        (
            "payroll_components",
            "created_at",
            "ALTER TABLE payroll_components ADD COLUMN created_at TEXT;",
        ),
        // Tunjangan tetap = dasar BPJS (v45, Q-181 (a)). Bawaan tidak ditandai.
        (
            "payroll_components",
            "dasar_bpjs",
            "ALTER TABLE payroll_components ADD COLUMN dasar_bpjs INTEGER NOT NULL DEFAULT 0 CHECK (dasar_bpjs IN (0, 1));",
        ),
        (
            "payroll_components",
            "basis_persen",
            "ALTER TABLE payroll_components ADD COLUMN basis_persen TEXT NOT NULL DEFAULT 'BASIC' CHECK (basis_persen IN ('BASIC', 'GROSS'));",
        ),
        (
            "master_data",
            "created_at",
            "ALTER TABLE master_data ADD COLUMN created_at TEXT;",
        ),
    ] {
        ensure_column(&connection, table, column, sql)?;
    }

    // Shift tujuan sesi lanjutan. 0 = belum ditentukan, sehingga pemasangan
    // lama yang hanya menyalakan izinkan_multi_sesi tetap memakai pencocokan
    // jendela otomatis seperti sebelumnya.
    ensure_column(
        &connection,
        "tbl_shift",
        "shift_lanjutan_id",
        "ALTER TABLE tbl_shift ADD COLUMN shift_lanjutan_id INTEGER DEFAULT 0;",
    )?;

    // Isi kolom tambahan barang (v25, JSON berkunci id_kolom). NULL = belum
    // ada isi, sama dengan `{}`.
    ensure_column(
        &connection,
        "inventory_barang",
        "atribut",
        "ALTER TABLE inventory_barang ADD COLUMN atribut TEXT;",
    )?;
    // Hapus permanen kolom tambahan (v26). NULL = belum dihapus.
    ensure_column(
        &connection,
        "inventory_kolom",
        "dihapus_pada",
        "ALTER TABLE inventory_kolom ADD COLUMN dihapus_pada TEXT;",
    )?;
    // Jumlah desimal per barang (v27): 1 = setiap jumlah disimpan ×100.
    ensure_column(
        &connection,
        "inventory_barang",
        "desimal",
        "ALTER TABLE inventory_barang ADD COLUMN desimal INTEGER NOT NULL DEFAULT 0 CHECK (desimal IN (0, 1));",
    )?;
    // Lokasi palsu laporan driver (v35). NULL = tidak diperiksa.
    ensure_column(
        &connection,
        "drv_laporan",
        "lokasi_palsu",
        "ALTER TABLE drv_laporan ADD COLUMN lokasi_palsu INTEGER CHECK (lokasi_palsu IS NULL OR lokasi_palsu IN (0, 1));",
    )?;
    // Organisasi karyawan (v36). Kosong = belum dipetakan ke master.
    for (column, alter_sql) in [
        ("id_cabang", "ALTER TABLE master_data ADD COLUMN id_cabang TEXT;"),
        ("id_divisi", "ALTER TABLE master_data ADD COLUMN id_divisi TEXT;"),
        ("id_jabatan", "ALTER TABLE master_data ADD COLUMN id_jabatan TEXT;"),
        ("id_atasan", "ALTER TABLE master_data ADD COLUMN id_atasan TEXT;"),
        // Karyawan keluar (v40). Hanya terisi lewat tarikan snapshot.
        ("id_keluar", "ALTER TABLE master_data ADD COLUMN id_keluar TEXT;"),
    ] {
        ensure_column(&connection, "master_data", column, alter_sql)?;
    }
    // Isian lembur dan tukar shift (v38), tanpa CHECK: ditegakkan aplikasi.
    for (column, alter_sql) in [
        ("jam_mulai", "ALTER TABLE hr_pengajuan ADD COLUMN jam_mulai TEXT;"),
        ("jam_selesai", "ALTER TABLE hr_pengajuan ADD COLUMN jam_selesai TEXT;"),
        ("id_karyawan_tukar", "ALTER TABLE hr_pengajuan ADD COLUMN id_karyawan_tukar TEXT;"),
        ("id_shift_asal", "ALTER TABLE hr_pengajuan ADD COLUMN id_shift_asal INTEGER;"),
        ("id_shift_tukar", "ALTER TABLE hr_pengajuan ADD COLUMN id_shift_tukar INTEGER;"),
    ] {
        ensure_column(&connection, "hr_pengajuan", column, alter_sql)?;
    }
    connection
        .execute_batch("CREATE INDEX IF NOT EXISTS idx_hr_pengajuan_tukar ON hr_pengajuan(id_karyawan_tukar, tanggal_mulai);")
        .map_err(|_| "Indeks tukar shift tidak dapat dibuat.".to_string())?;
    // Reimbursement (v39), tanpa CHECK: ditegakkan aplikasi.
    for (table, column, alter_sql) in [
        ("hr_jenis_pengajuan", "batas_bulanan", "ALTER TABLE hr_jenis_pengajuan ADD COLUMN batas_bulanan INTEGER;"),
        ("hr_pengajuan", "nominal", "ALTER TABLE hr_pengajuan ADD COLUMN nominal INTEGER;"),
        ("hr_pengajuan_keputusan", "nominal_disetujui", "ALTER TABLE hr_pengajuan_keputusan ADD COLUMN nominal_disetujui INTEGER;"),
    ] {
        ensure_column(&connection, table, column, alter_sql)?;
    }
    // Sesudah `batas_bulanan` dipastikan ada: seed menulis kolom itu.
    super::hr_pengajuan::seed_jenis_bawaan(&connection)
        .map_err(|_| "Jenis pengajuan bawaan tidak dapat disiapkan.".to_owned())?;
    // Hapus barang (v32). NULL = belum dihapus.
    ensure_column(
        &connection,
        "inventory_barang",
        "dihapus_pada",
        "ALTER TABLE inventory_barang ADD COLUMN dihapus_pada TEXT;",
    )?;
    // Hapus permanen akun yang belum dipakai (v46). NULL = belum dihapus.
    ensure_column(
        &connection,
        "keu_akun",
        "dihapus_pada",
        "ALTER TABLE keu_akun ADD COLUMN dihapus_pada TEXT;",
    )?;
    // Sumber jurnal `Inventaris` (v28).
    // Cara bayar pengajuan (v31). Baris lama otomatis Tunai.
    ensure_column(
        &connection,
        "inventory_pengajuan",
        "cara_bayar",
        "ALTER TABLE inventory_pengajuan ADD COLUMN cara_bayar TEXT NOT NULL DEFAULT 'Tunai' CHECK (cara_bayar IN ('Tunai', 'Cicilan'));",
    )?;
    ensure_journal_source_values(&connection)?;
    ensure_periode_kinerja_values(&connection)?;

    // Hari kerja mingguan shift (v24), teks kanonik
    // `hari_kerja::validate_hari_kerja`. Bawaan tujuh hari: shift lama tidak
    // tiba-tiba punya hari libur.
    ensure_column(
        &connection,
        "tbl_shift",
        "hari_kerja",
        "ALTER TABLE tbl_shift ADD COLUMN hari_kerja TEXT DEFAULT '1,2,3,4,5,6,7';",
    )?;

    let has_holiday_table: bool = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'tbl_hari_libur';",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false);
    if !has_holiday_table {
        connection
            .execute_batch(
                r#"
            CREATE TABLE IF NOT EXISTS tbl_hari_libur (
                id_libur INTEGER PRIMARY KEY AUTOINCREMENT,
                tanggal TEXT UNIQUE NOT NULL,
                nama_libur TEXT NOT NULL,
                jenis_libur TEXT DEFAULT 'Libur Nasional',
                keterangan TEXT,
                status_aktif INTEGER DEFAULT 1
            );
            CREATE INDEX IF NOT EXISTS idx_local_hari_libur_tanggal
                ON tbl_hari_libur(tanggal, status_aktif);
            "#,
            )
            .map_err(|_| "Tabel hari libur lokal tidak dapat dimigrasikan.".to_owned())?;
    }

    let has_company_profile: bool = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'company_profile';",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false);
    if !has_company_profile {
        connection
            .execute_batch(
                r#"
            CREATE TABLE IF NOT EXISTS company_profile (
                id TEXT PRIMARY KEY DEFAULT 'default_company',
                company_name TEXT NOT NULL DEFAULT 'YOUR COMPANY',
                branch_name TEXT,
                logo_url TEXT,
                signature_url TEXT,
                address TEXT,
                phone TEXT,
                email TEXT,
                website TEXT,
                leader_name TEXT,
                leader_title TEXT,
                leader_nip TEXT,
                card_terms TEXT,
                timezone TEXT DEFAULT 'Asia/Jakarta',
                updated_at TEXT NOT NULL
            );
            "#,
            )
            .map_err(|_| "Tabel profil perusahaan lokal tidak dapat dimigrasikan.".to_owned())?;
    }

    let has_id_card_template: bool = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'id_card_template';",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false);
    if !has_id_card_template {
        connection
            .execute_batch(
                r#"
            CREATE TABLE IF NOT EXISTS id_card_template (
                id TEXT PRIMARY KEY DEFAULT 'default_template',
                name TEXT NOT NULL DEFAULT 'Default ID Card Template',
                orientation TEXT NOT NULL DEFAULT 'landscape',
                front_bg_url TEXT,
                back_bg_url TEXT,
                elements_json TEXT NOT NULL,
                is_active INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
            )
            .map_err(|_| "Tabel template ID card lokal tidak dapat dimigrasikan.".to_owned())?;
    }

    // Idempotent column migrations for legacy operational databases.
    for (column, sql) in [
        (
            "timestamp_input",
            "ALTER TABLE import_offline ADD COLUMN timestamp_input TEXT;",
        ),
        (
            "id_unik",
            "ALTER TABLE import_offline ADD COLUMN id_unik TEXT;",
        ),
        (
            "status_absen",
            "ALTER TABLE import_offline ADD COLUMN status_absen TEXT;",
        ),
        (
            "status_proses",
            "ALTER TABLE import_offline ADD COLUMN status_proses TEXT DEFAULT 'Belum Diproses';",
        ),
        (
            "diproses_pada",
            "ALTER TABLE import_offline ADD COLUMN diproses_pada TEXT;",
        ),
        (
            "pesan_error",
            "ALTER TABLE import_offline ADD COLUMN pesan_error TEXT;",
        ),
    ] {
        ensure_column(&connection, "import_offline", column, sql)?;
    }

    connection
        .execute_batch(
            r#"
            UPDATE desktop_sync_outbox
            SET domain = 'log-scan'
            WHERE domain IN ('scan-log', 'scan_log', 'log_scan');
            DELETE FROM desktop_entity_revision AS legacy
            WHERE legacy.domain IN ('scan-log', 'scan_log', 'log_scan')
              AND EXISTS (
                SELECT 1 FROM desktop_entity_revision AS canonical
                WHERE canonical.domain = 'log-scan'
                  AND canonical.entity_key = legacy.entity_key
              );
            UPDATE desktop_entity_revision
            SET domain = 'log-scan'
            WHERE domain IN ('scan-log', 'scan_log', 'log_scan');
            "#,
        )
        .map_err(|_| "Domain sinkronisasi log scan lokal tidak dapat dinormalisasi.".to_owned())?;

    Ok(())
}

/// Tabel operasional lokal yang isinya 100% milik satu database cloud.
///
/// Semuanya adalah cache dari Turso: tidak ada satu pun baris di sini yang
/// bermakna tanpa database asalnya. Ketika perangkat dipindahkan ke database
/// Turso lain, isi tabel-tabel inilah yang harus hilang.
const CLOUD_MIRRORED_TABLES: &[&str] = &[
    "absensi_harian",
    "log_scan",
    "koreksi_admin",
    "import_offline",
    "audit_absensi",
    "backup_karyawan",
    "id_card",
    "id_card_template",
    "master_data",
    "tbl_shift",
    "tbl_hari_libur",
    "hari_libur_whitelist",
    "company_profile",
    "payroll_audit_logs",
    "payroll_items",
    "payroll_runs",
    "payroll_components",
    "salary_configs",
    "overtime_tier_rules",
    "tax_rules",
    "bpjs_rules",
    "personil_foto",
    "personil_wajah",
    "inventory_barang",
    "inventory_mutasi",
    "inventory_unit",
    "inventory_servis",
    "inventory_pengajuan",
    "inventory_pengajuan_baris",
    "inventory_penerimaan",
    "inventory_penerimaan_foto",
    // v31: kontrak cicilan pembelian, milik perusahaan database asalnya.
    "keu_cicilan",
    "keu_cicilan_jadwal",
    "keu_cicilan_bayar",
    "keu_cicilan_bayar_batal",
    "inventory_kolom",
    "keu_akun",
    "keu_jurnal",
    "keu_jurnal_baris",
    "keu_pinjaman",
    "keu_pinjaman_mutasi",
    "keu_pinjaman_tunda",
    "keu_tutup_buku",
    // v34: perjalanan driver / surat jalan, milik perusahaan database asalnya.
    "drv_jenis_kendaraan",
    "drv_kategori_tujuan",
    "drv_kendaraan",
    "drv_lokasi",
    "drv_perjalanan",
    "drv_muatan",
    "drv_laporan",
    "drv_laporan_muatan",
    "drv_laporan_foto",
    "drv_upah_bayar",
    "drv_upah_bayar_baris",
    // v36: organisasi dan kontrak HRIS. Profil dan dokumen khusus cloud, tidak
    // pernah ada di SQLite perangkat.
    "hr_cabang",
    "hr_divisi",
    "hr_divisi_nama",
    "hr_jabatan",
    "hr_kontrak",
    // v37: pengajuan dan jatah cuti. Lampirannya khusus cloud.
    "hr_jenis_pengajuan",
    "hr_pengajuan",
    "hr_pengajuan_keputusan",
    "hr_cuti_penyesuaian",
    // v39: pembayaran terpisah reimbursement dan cuti diuangkan.
    "hr_reimburse_bayar",
    "hr_reimburse_bayar_baris",
    // v41: penilaian kinerja, tersinkron semua (Q-71).
    "hr_kinerja_template",
    "hr_kinerja_aspek",
    "hr_kinerja_jabatan",
    "hr_kinerja_penilaian",
    "hr_kinerja_nilai",
    "hr_kinerja_keputusan",
];

/// Membuang seluruh jejak database cloud lama ketika perangkat dipindahkan ke
/// database Turso yang berbeda.
///
/// Tanpa ini, memindah aplikasi ke database baru hanya mengganti kredensial:
/// karyawan, absensi, log scan, dan payroll dari database lama tetap tersimpan
/// di SQLite lokal, tetap tampil di layar, dan outbox lama tetap terdorong ke
/// database baru. Snapshot pull tidak bisa membereskannya karena `delete_missing`
/// sengaja dimatikan untuk hampir semua tabel — cloud kosong memang tidak boleh
/// menghapus data lokal yang belum pernah dilacak server. Jadi pembersihan wajib
/// dilakukan tepat di titik perpindahan database.
///
/// Yang sengaja DIPERTAHANKAN: `desktop_schema_migration`, `desktop_device_identity`,
/// dan `desktop_client_identity` (identitas perangkat dipakai untuk membuka vault
/// kredensial yang baru saja ditulis), serta setting koneksi milik perangkat ini
/// (`device_local_setting_keys`) yang justru menentukan database tujuan baru.
pub fn reset_cloud_linked_data(
    path: &Path,
    device_local_setting_keys: &[&str],
) -> Result<(), CommandError> {
    let mut connection = database(path)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    // Foreign key antar tabel cache tidak relevan saat seluruh cache dibuang.
    transaction
        .execute_batch("PRAGMA defer_foreign_keys = ON;")
        .map_err(|_| CommandError::internal())?;

    for table in CLOUD_MIRRORED_TABLES {
        transaction
            .execute(&format!("DELETE FROM {table};"), [])
            .map_err(|_| {
                CommandError::new(
                    "LOCAL_RESET_FAILED",
                    "Data lokal database lama tidak dapat dibersihkan.",
                )
            })?;
    }

    // Setting operasional ikut dibuang, kecuali kunci koneksi perangkat ini.
    let placeholders = vec!["?"; device_local_setting_keys.len()].join(", ");
    transaction
        .execute(
            &format!("DELETE FROM setting_gex_system WHERE key NOT IN ({placeholders});"),
            rusqlite::params_from_iter(device_local_setting_keys.iter()),
        )
        .map_err(|_| {
            CommandError::new(
                "LOCAL_RESET_FAILED",
                "Pengaturan lokal database lama tidak dapat dibersihkan.",
            )
        })?;

    // Seluruh state sinkronisasi milik database lama: outbox yang belum terkirim
    // ke database lama TIDAK boleh dikirim ke database baru.
    transaction
        .execute_batch(
            r#"
            DELETE FROM desktop_sync_outbox;
            DELETE FROM desktop_sync_conflict;
            DELETE FROM desktop_entity_revision;
            DELETE FROM desktop_sync_cursor;
            DELETE FROM desktop_sync_table_cursor;
            DELETE FROM desktop_credential_alias;
            DELETE FROM desktop_credential_index;
            DELETE FROM desktop_login_rate_limit;
            "#,
        )
        .map_err(|_| {
            CommandError::new(
                "LOCAL_RESET_FAILED",
                "Status sinkronisasi database lama tidak dapat dibersihkan.",
            )
        })?;

    // Tarif default payroll bukan data cloud, melainkan seed bawaan aplikasi.
    // Tabelnya baru saja dikosongkan, jadi tanam ulang di transaksi yang sama.
    seed_payroll_rate_tables(&transaction).map_err(|message| {
        CommandError::new("LOCAL_RESET_FAILED", message)
    })?;
    // Bagan akun bawaan sama halnya: seed aplikasi, bukan data database lama.
    super::accounting::seed_akun_bawaan(&transaction).map_err(|_| {
        CommandError::new("LOCAL_RESET_FAILED", "Bagan akun bawaan tidak dapat disiapkan.")
    })?;
    super::hr_pengajuan::seed_jenis_bawaan(&transaction).map_err(|_| {
        CommandError::new("LOCAL_RESET_FAILED", "Jenis pengajuan bawaan tidak dapat disiapkan.")
    })?;

    transaction.commit().map_err(|_| CommandError::internal())?;

    // Snapshot login offline terikat ke origin database lama, jadi sudah tidak
    // pernah bisa dipakai lagi. Buang berkasnya supaya kredensial operator
    // database lama tidak tertinggal di perangkat. Vault koneksi Turso
    // (`turso_config.*`) justru baru saja ditulis untuk database baru — jangan
    // disentuh.
    let credentials_dir = path.join("credentials");
    if let Ok(entries) = std::fs::read_dir(&credentials_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("turso_config.") {
                continue;
            }
            let _ = std::fs::remove_file(entry.path());
        }
    }

    Ok(())
}

pub fn save_credential_index(
    path: &Path,
    credential: &OfflineCredential,
) -> Result<(), CommandError> {
    let mut connection = database(path)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            r#"
      INSERT INTO desktop_credential_index (
        identity_key, operator_id, username, kode_operator, role_key,
        permission_revision, provisioned_at, offline_valid_until, server_origin
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(identity_key) DO UPDATE SET
        operator_id = excluded.operator_id,
        username = excluded.username,
        kode_operator = excluded.kode_operator,
        role_key = excluded.role_key,
        permission_revision = excluded.permission_revision,
        provisioned_at = excluded.provisioned_at,
        offline_valid_until = excluded.offline_valid_until,
        server_origin = excluded.server_origin;
      "#,
            params![
                credential.identity_key,
                credential.operator.id,
                credential.operator.username,
                credential.operator.kode_operator,
                credential.operator.role_key,
                credential.operator.permission_revision,
                credential.provisioned_at,
                credential.offline_valid_until,
                credential.server_origin,
            ],
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "DELETE FROM desktop_credential_alias WHERE identity_key = ?;",
            params![credential.identity_key],
        )
        .map_err(|_| CommandError::internal())?;

    for alias in [
        normalize_identifier(&credential.operator.username),
        normalize_identifier(&credential.operator.kode_operator),
    ] {
        transaction
            .execute(
                r#"
        INSERT INTO desktop_credential_alias (alias, server_origin, identity_key)
        VALUES (?, ?, ?)
        ON CONFLICT(alias, server_origin) DO UPDATE SET
          identity_key = excluded.identity_key;
        "#,
                params![alias, credential.server_origin, credential.identity_key],
            )
            .map_err(|_| CommandError::internal())?;
    }
    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(())
}

pub fn find_identity_key(
    path: &Path,
    server_origin: &str,
    identifier: &str,
) -> Result<Option<String>, CommandError> {
    database(path)?
        .query_row(
            r#"
      SELECT identity_key FROM desktop_credential_alias
      WHERE alias = ? AND server_origin = ? LIMIT 1;
      "#,
            params![normalize_identifier(identifier), server_origin],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())
}

pub fn audit(path: &Path, operator_id: Option<i64>, event_type: &str, detail: Option<&str>) {
    if let Ok(connection) = database(path) {
        let _ = connection.execute(
            r#"
      INSERT INTO desktop_security_audit (operator_id, event_type, event_at, detail)
      VALUES (?, ?, ?, ?);
      "#,
            params![operator_id, event_type, now_epoch_seconds(), detail],
        );
    }
}

pub fn get_system_setting(path: &Path, key: &str) -> Result<Option<String>, CommandError> {
    database(path)?
        .query_row(
            "SELECT value FROM setting_gex_system WHERE key = ? LIMIT 1;",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())
}

pub fn set_system_setting(path: &Path, key: &str, value: &str) -> Result<(), CommandError> {
    database(path)?
        .execute(
            "INSERT INTO setting_gex_system (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value;",
            params![key, value],
        )
        .map_err(|_| CommandError::internal())?;
    Ok(())
}

fn login_identifier_hash(identifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(normalize_identifier(identifier).as_bytes());
    hex::encode(hasher.finalize())
}

pub fn login_lock_remaining(path: &Path, identifier: &str) -> Result<Option<i64>, CommandError> {
    let connection = database(path)?;
    let identifier_hash = login_identifier_hash(identifier);
    let now = now_epoch_seconds();
    let locked_until: Option<i64> = connection
        .query_row(
            "SELECT locked_until FROM desktop_login_rate_limit WHERE identifier_hash = ?;",
            [&identifier_hash],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?
        .flatten();
    if let Some(until) = locked_until.filter(|until| *until > now) {
        return Ok(Some(until.saturating_sub(now)));
    }
    if locked_until.is_some() {
        connection
            .execute(
                "DELETE FROM desktop_login_rate_limit WHERE identifier_hash = ?;",
                [&identifier_hash],
            )
            .map_err(|_| CommandError::internal())?;
    }
    Ok(None)
}

pub fn record_failed_login(path: &Path, identifier: &str) -> Result<Option<i64>, CommandError> {
    let connection = database(path)?;
    let identifier_hash = login_identifier_hash(identifier);
    let now = now_epoch_seconds();
    connection
        .execute(
            r#"INSERT INTO desktop_login_rate_limit (
                identifier_hash, failed_attempts, locked_until, last_attempt_at
            ) VALUES (?, 1, NULL, ?)
            ON CONFLICT(identifier_hash) DO UPDATE SET
                failed_attempts = desktop_login_rate_limit.failed_attempts + 1,
                locked_until = CASE
                    WHEN desktop_login_rate_limit.failed_attempts + 1 >= 5 THEN ? + 120
                    ELSE desktop_login_rate_limit.locked_until
                END,
                last_attempt_at = excluded.last_attempt_at;"#,
            params![identifier_hash, now, now],
        )
        .map_err(|_| CommandError::internal())?;
    login_lock_remaining(path, identifier)
}

pub fn clear_login_failures(path: &Path, identifier: &str) -> Result<(), CommandError> {
    database(path)?
        .execute(
            "DELETE FROM desktop_login_rate_limit WHERE identifier_hash = ?;",
            [login_identifier_hash(identifier)],
        )
        .map_err(|_| CommandError::internal())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::payroll_seed;
    use super::{
        clear_login_failures, database, get_or_create_device_id, initialize, login_lock_remaining,
        record_failed_login, reset_cloud_linked_data, set_system_setting,
    };

    #[test]
    fn initializes_operational_schema_idempotently() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("first initialization");
        initialize(directory.path()).expect("second initialization");

        let connection = database(directory.path()).expect("database connection");
        for table in [
            "master_data",
            "tbl_shift",
            "log_scan",
            "absensi_harian",
            "desktop_sync_outbox",
            "desktop_sync_cursor",
            "desktop_sync_conflict",
            "desktop_login_rate_limit",
            "desktop_device_identity",
        ] {
            let total: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?;",
                    [table],
                    |row| row.get(0),
                )
                .expect("schema query");
            assert_eq!(total, 1, "missing table {table}");
        }

        let migrations: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM desktop_schema_migration;",
                [],
                |row| row.get(0),
            )
            .expect("migration count");
        assert_eq!(migrations, 5);
    }

    /// Pindah database cloud harus membuang seluruh cache database lama, tetapi
    /// tidak boleh menyentuh identitas perangkat, kunci koneksi perangkat, atau
    /// seed tarif payroll bawaan aplikasi.
    #[test]
    fn switching_cloud_database_purges_old_local_data() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("initialize schema");
        let device_id = get_or_create_device_id(directory.path()).expect("device id");

        let connection = database(directory.path()).expect("database connection");
        connection
            .execute(
                "INSERT INTO master_data (id_unik, kode_karyawan, nama, divisi, id_shift) VALUES ('E1', 'K1', 'Karyawan Lama', 'Dapur', 1);",
                [],
            )
            .expect("seed employee");
        connection
            .execute(
                "INSERT INTO desktop_sync_outbox (event_id, client_id, domain, operation, entity_key, payload_json, status, created_at, updated_at) VALUES ('EV1', 'C1', 'employee', 'update', 'E1', '{}', 'pending', 0, 0);",
                [],
            )
            .expect("seed outbox");
        drop(connection);

        set_system_setting(directory.path(), "geofence_radius", "250").expect("seed setting");
        set_system_setting(
            directory.path(),
            "turso_database_url",
            "libsql://lama.turso.io",
        )
        .expect("seed device-local setting");

        let credentials = directory.path().join("credentials");
        std::fs::create_dir_all(&credentials).expect("credentials directory");
        std::fs::write(credentials.join("operator-lama.stronghold"), b"x").expect("write snapshot");
        std::fs::write(credentials.join("turso_config.vault"), b"y").expect("write vault");

        reset_cloud_linked_data(directory.path(), &["turso_database_url", "turso_auth_token"])
            .expect("reset local workspace");

        let connection = database(directory.path()).expect("database connection");
        for table in ["master_data", "desktop_sync_outbox", "desktop_entity_revision"] {
            let total: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table};"), [], |row| {
                    row.get(0)
                })
                .expect("count rows");
            assert_eq!(total, 0, "{table} masih menyimpan data database lama");
        }

        let leftover_settings: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM setting_gex_system WHERE key = 'geofence_radius';",
                [],
                |row| row.get(0),
            )
            .expect("count settings");
        assert_eq!(leftover_settings, 0, "setting database lama harus terbuang");

        let kept_url: String = connection
            .query_row(
                "SELECT value FROM setting_gex_system WHERE key = 'turso_database_url';",
                [],
                |row| row.get(0),
            )
            .expect("device-local setting harus dipertahankan");
        assert_eq!(kept_url, "libsql://lama.turso.io");

        // Tarif default payroll ditanam ulang, bukan ikut terbuang.
        let tax_rules: i64 = connection
            .query_row("SELECT COUNT(*) FROM tax_rules;", [], |row| row.get(0))
            .expect("count tax rules");
        assert!(tax_rules > 0, "seed tarif pajak harus ditanam ulang");
        drop(connection);

        // Identitas perangkat dipakai membuka vault koneksi yang baru ditulis.
        assert_eq!(
            get_or_create_device_id(directory.path()).expect("device id"),
            device_id
        );
        assert!(!credentials.join("operator-lama.stronghold").is_file());
        assert!(credentials.join("turso_config.vault").is_file());
    }

    #[test]
    fn login_is_temporarily_locked_after_five_failures() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("initialize schema");
        for _ in 0..4 {
            assert_eq!(
                record_failed_login(directory.path(), " Operator.Test ").expect("record failure"),
                None
            );
        }
        assert!(record_failed_login(directory.path(), "operator.test")
            .expect("record fifth failure")
            .is_some());
        assert!(login_lock_remaining(directory.path(), "OPERATOR.TEST")
            .expect("read lock")
            .is_some());
        clear_login_failures(directory.path(), "operator.test").expect("clear failures");
        assert_eq!(
            login_lock_remaining(directory.path(), "operator.test").expect("read cleared lock"),
            None
        );
    }

    #[test]
    fn device_identity_is_local_and_stable() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("initialize schema");
        let first = get_or_create_device_id(directory.path()).expect("first device id");
        let second = get_or_create_device_id(directory.path()).expect("second device id");
        assert_eq!(first, second);
        assert!(first.starts_with("device-"));
        assert_eq!(first.len(), 71);
    }

    #[test]
    fn tarif_default_lokal_memakai_id_yang_sama_dengan_cloud() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("local schema");
        let connection = database(directory.path()).expect("local database");

        // Id seed lokal harus identik dengan seed cloud. Dulu lokal memakai
        // `tax-p17-1` sementara cloud `tax_p17_1`, sehingga baris lokal ikut
        // terdorong ke cloud dan bracket PASAL_17 menjadi dobel.
        for table in ["tax_rules", "bpjs_rules", "overtime_tier_rules"] {
            let mut statement = connection
                .prepare(&format!("SELECT id FROM {table};"))
                .expect("rate query");
            let ids = statement
                .query_map([], |row| row.get::<_, String>(0))
                .expect("rate rows")
                .collect::<Result<Vec<_>, _>>()
                .expect("rate ids");
            assert!(!ids.is_empty(), "{table} harus punya tarif default");
            for id in &ids {
                assert!(
                    payroll_seed::DEFAULT_RATE_IDS.contains(&id.as_str()),
                    "{table} memuat id tak terdaftar di payroll_seed: {id}"
                );
                assert!(
                    !payroll_seed::LEGACY_RATE_IDS.contains(&id.as_str()),
                    "{table} masih memuat id seed lama: {id}"
                );
            }
        }

        // PPh 21 butuh Pasal 17 dan TER; lokal dulu hanya punya Pasal 17.
        for category in ["PASAL_17", "TER_A", "TER_B", "TER_C"] {
            let total: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM tax_rules WHERE category = ?;",
                    [category],
                    |row| row.get(0),
                )
                .expect("tax category count");
            assert!(total > 0, "kategori tarif {category} tidak ter-seed di lokal");
        }
    }

    #[test]
    fn seed_tarif_lama_dibersihkan_saat_inisialisasi_ulang() {
        let directory = tempdir().expect("temporary directory");
        initialize(directory.path()).expect("local schema");
        let connection = database(directory.path()).expect("local database");
        connection
            .execute(
                "INSERT INTO tax_rules (id, category, bracket_min, bracket_max, rate_percentage, effective_date)
                 VALUES ('tax-p17-1', 'PASAL_17', 0, 60000000, 5.0, '2024-01-01');",
                [],
            )
            .expect("legacy row");
        drop(connection);

        initialize(directory.path()).expect("re-initialize");
        let connection = database(directory.path()).expect("local database");
        let leftover: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM tax_rules WHERE id = 'tax-p17-1';",
                [],
                |row| row.get(0),
            )
            .expect("legacy count");
        assert_eq!(leftover, 0, "baris seed lama harus dibersihkan");
    }
}

#[cfg(test)]
mod tests_journal_source_values {
    /// Jurnal lama dibangun ulang untuk sumber `Inventaris` tanpa kehilangan
    /// baris, indeks, maupun trigger (di cloud trigger itulah yang mengisi
    /// `sync_append_log`), dan baris yang disalin tidak memicu trigger.
    #[test]
    fn jurnal_lama_dibangun_ulang_untuk_sumber_inventaris() {
        let connection = rusqlite::Connection::open_in_memory().expect("database memori");
        connection
            .execute_batch(
                "CREATE TABLE keu_jurnal (
                    id_jurnal TEXT PRIMARY KEY,
                    tanggal TEXT NOT NULL,
                    seri TEXT NOT NULL,
                    nomor_urut INTEGER NOT NULL CHECK (nomor_urut > 0),
                    nomor TEXT NOT NULL,
                    keterangan TEXT NOT NULL,
                    sumber TEXT NOT NULL CHECK (sumber IN ('Manual', 'Kasbon', 'Payroll', 'Pembayaran', 'Tagihan', 'Pembatalan')),
                    id_sumber TEXT,
                    id_jurnal_batal TEXT,
                    dibuat_oleh TEXT NOT NULL,
                    created_at TEXT NOT NULL DEFAULT (datetime('now'))
                );
                CREATE INDEX idx_keu_jurnal_tanggal ON keu_jurnal(tanggal);
                CREATE TABLE sync_append_log (id INTEGER PRIMARY KEY AUTOINCREMENT, table_name TEXT, entity_key TEXT);
                CREATE TRIGGER trg_sync_append_keu_jurnal AFTER INSERT ON keu_jurnal
                BEGIN
                  INSERT INTO sync_append_log (table_name, entity_key) VALUES ('keu_jurnal', NEW.id_jurnal);
                END;
                INSERT INTO keu_jurnal (id_jurnal, tanggal, seri, nomor_urut, nomor, keterangan, sumber, dibuat_oleh)
                VALUES ('jrn-1', '2026-10-01', 'D0001', 1, 'JU/2026/D0001/0001', 'Saldo awal', 'Manual', 'admin');",
            )
            .expect("tabel lama");

        super::ensure_journal_source_values(&connection).expect("bangun ulang");
        super::ensure_journal_source_values(&connection).expect("idempoten");

        let hitung = |sql: &str| -> i64 {
            connection
                .query_row(sql, [], |row| row.get(0))
                .expect("hitung")
        };
        assert_eq!(hitung("SELECT COUNT(*) FROM keu_jurnal WHERE id_jurnal = 'jrn-1';"), 1);
        assert_eq!(
            hitung("SELECT COUNT(*) FROM sync_append_log;"),
            1,
            "penyalinan baris tidak boleh tercatat ulang di sync_append_log",
        );
        assert_eq!(
            hitung("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('idx_keu_jurnal_tanggal', 'trg_sync_append_keu_jurnal');"),
            2,
        );

        connection
            .execute(
                "INSERT INTO keu_jurnal (id_jurnal, tanggal, seri, nomor_urut, nomor, keterangan, sumber, dibuat_oleh)
                 VALUES ('jrn-inv-mut-1', '2026-10-02', 'D0001', 2, 'JU/2026/D0001/0002', 'Pengadaan', 'Inventaris', 'admin');",
                [],
            )
            .expect("sumber Inventaris diterima CHECK baru");
        assert_eq!(hitung("SELECT COUNT(*) FROM sync_append_log;"), 2, "trigger tetap hidup");
        connection
            .execute(
                "INSERT INTO keu_jurnal (id_jurnal, tanggal, seri, nomor_urut, nomor, keterangan, sumber, dibuat_oleh)
                 VALUES ('jrn-cby-1', '2026-10-03', 'D0001', 3, 'JU/2026/D0001/0003', 'Bayar cicilan', 'Cicilan', 'admin');",
                [],
            )
            .expect("sumber Cicilan diterima CHECK baru");
        assert!(connection
            .execute(
                "UPDATE keu_jurnal SET sumber = 'Asing' WHERE id_jurnal = 'jrn-1';",
                [],
            )
            .is_err());
    }
}
