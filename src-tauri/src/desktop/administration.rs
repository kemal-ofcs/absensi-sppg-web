use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

use super::{config::DesktopState, models::CommandError, storage, sync};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// Kembar `STATUS_KEHADIRAN_IMPORT` di `services/offline-import.ts`.
const STATUS_KEHADIRAN_IMPORT: &[&str] = &["Hadir", "Sakit", "Izin", "Dispen", "Alfa"];
/// Kembar `STATUS_ABSEN_IMPORT` di `services/offline-import.ts`.
const STATUS_ABSEN_IMPORT: &[&str] = &[
    "Lengkap",
    "Belum Pulang",
    "Perlu Verifikasi",
    "Tidak Hadir",
    "Tepat Waktu",
    "Terlambat",
    "Datang Lebih Awal",
];

/// Jam 24 jam `HH:mm` (dan `HH:mm:ss` bila `allow_seconds`), kembar dengan
/// `JAM_KOREKSI` di `services/correction.ts` dan `TIME` di `offline-import.ts`.
fn is_clock(raw: &str, allow_seconds: bool) -> bool {
    let part = |p: &str, max: u32| {
        p.len() == 2
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u32>().is_ok_and(|v| v <= max)
    };
    match raw.split(':').collect::<Vec<_>>().as_slice() {
        [h, m] => part(h, 23) && part(m, 59),
        [h, m, s] if allow_seconds => part(h, 23) && part(m, 59) && part(s, 59),
        _ => false,
    }
}

/// `id_shift` dari formulir berupa angka, sedangkan `text()` hanya membaca
/// string — pilihan shift dulu selalu terbaca kosong dan diabaikan.
fn read_explicit_shift(draft: &Value) -> Option<i64> {
    match draft.get("id_shift")? {
        Value::Number(number) => number.as_i64(),
        Value::String(raw) => raw.trim().parse().ok(),
        _ => None,
    }
    .filter(|id| *id > 0)
}

fn shift_exists(transaction: &Transaction<'_>, id_shift: i64) -> Result<bool, CommandError> {
    transaction
        .query_row(
            "SELECT 1 FROM tbl_shift WHERE id_shift = ? LIMIT 1;",
            [id_shift],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
        .map_err(|_| CommandError::internal())
}

fn normalize_date(raw: &str) -> String {
    let raw = raw.trim();
    if raw.len() == 10 {
        let parts: Vec<&str> = raw.split('/').collect();
        if parts.len() == 3 && parts[0].len() == 2 && parts[1].len() == 2 && parts[2].len() == 4 {
            return format!("{}-{}-{}", parts[2], parts[1], parts[0]);
        }
        let parts_dash: Vec<&str> = raw.split('-').collect();
        if parts_dash.len() == 3
            && parts_dash[0].len() == 2
            && parts_dash[1].len() == 2
            && parts_dash[2].len() == 4
        {
            return format!("{}-{}-{}", parts_dash[2], parts_dash[1], parts_dash[0]);
        }
    }
    raw.to_owned()
}

fn clean_time(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 19 && s.chars().nth(10) == Some(' ') {
        s[11..].to_string()
    } else if s.len() >= 16 && s.chars().nth(10) == Some(' ') {
        s[11..].to_string()
    } else {
        s.to_string()
    }
}

fn parse_time_min(raw: &str) -> Option<i64> {
    let clean = if raw.contains(' ') {
        raw.split(' ').nth(1).unwrap_or(raw)
    } else if raw.contains('T') {
        raw.split('T').nth(1).unwrap_or(raw)
    } else {
        raw
    };
    let parts: Vec<&str> = clean.split(':').collect();
    if parts.len() < 2 {
        return None;
    }
    let h = parts[0].parse::<i64>().ok()?;
    let m = parts[1].parse::<i64>().ok()?;
    Some(h * 60 + m)
}

/// Aturan jam kerja shift `(jam_masuk, jam_pulang, jam_kerja_normal,
/// istirahat, offset_istirahat)` untuk perhitungan ulang jalur admin.
type ShiftClockRules = (String, String, i64, i64, i64);

fn load_shift_clock_rules(transaction: &Transaction<'_>, id_shift: i64) -> ShiftClockRules {
    transaction
        .query_row(
            "SELECT jam_masuk, jam_pulang, jam_kerja_normal_menit, istirahat_menit, COALESCE(offset_istirahat_mulai, 240) FROM tbl_shift WHERE id_shift = ? LIMIT 1;",
            params![id_shift],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or_else(|_| ("07:00".to_owned(), "15:00".to_owned(), 480, 60, 240))
}

/// Menghitung ulang metrik absensi dari jam masuk dan durasi hadir dengan
/// rumus yang sama dengan scanner (`time_policy::recalculate_from_clock`).
fn recalc_with_shift_rules(
    rules: &ShiftClockRules,
    check_in_minute: Option<i64>,
    duration_minutes: Option<i64>,
) -> super::time_policy::ClockRecalc {
    super::time_policy::recalculate_from_clock(
        check_in_minute,
        duration_minutes,
        &super::time_policy::ClockRules {
            start: &rules.0,
            end: &rules.1,
            normal_work_minutes: rules.2,
            break_minutes: rules.3,
            break_offset_minutes: rules.4,
        },
    )
}

/// Durasi hadir dari dua jam "HH:mm"; jam pulang yang lebih kecil dianggap
/// melewati tengah malam.
fn clock_duration(check_in_minute: Option<i64>, check_out_minute: Option<i64>) -> Option<i64> {
    match (check_in_minute, check_out_minute) {
        (Some(check_in), Some(check_out)) if check_out < check_in => {
            Some(check_out + 1440 - check_in)
        }
        (Some(check_in), Some(check_out)) => Some(check_out - check_in),
        _ => None,
    }
}

fn format_date_time_str(date_str: &str, time_str: &str) -> String {
    let clean_time = if time_str.contains(' ') {
        time_str.split(' ').nth(1).unwrap_or(time_str)
    } else if time_str.contains('T') {
        time_str.split('T').nth(1).unwrap_or(time_str)
    } else {
        time_str
    };
    if clean_time.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = clean_time.split(':').collect();
    if parts.len() < 2 {
        return String::new();
    }
    let h = parts[0].parse::<i64>().unwrap_or(0);
    let m = parts[1].parse::<i64>().unwrap_or(0);
    let s = if parts.len() >= 3 {
        parts[2].parse::<i64>().unwrap_or(0)
    } else {
        0
    };
    format!("{date_str} {h:02}:{m:02}:{s:02}")
}

fn time_matches_shift_window(
    time_str: &str,
    jam_masuk: &str,
    jam_pulang: &str,
    is_check_in: bool,
    awal_absen: i64,
    batas_masuk: i64,
    toleransi: i64,
    batas_pulang: i64,
) -> bool {
    let parse_min = |v: &str| -> i64 {
        let clean = if v.contains(' ') {
            v.split(' ').nth(1).unwrap_or(v)
        } else if v.contains('T') {
            v.split('T').nth(1).unwrap_or(v)
        } else {
            v
        };
        clean
            .split(':')
            .filter_map(|p| p.parse::<i64>().ok())
            .take(2)
            .enumerate()
            .map(|(idx, val)| if idx == 0 { val * 60 } else { val })
            .sum()
    };
    if time_str.is_empty() {
        return false;
    }
    let user_min = parse_min(time_str);
    if is_check_in {
        let shift_in = parse_min(jam_masuk);
        let mut diff = user_min - shift_in;
        if diff < -720 {
            diff += 1440;
        }
        if diff > 720 {
            diff -= 1440;
        }
        super::time_policy::is_within_entry_window(diff, awal_absen, batas_masuk, toleransi)
    } else {
        let shift_out = parse_min(jam_pulang);
        let mut diff = user_min - shift_out;
        if diff < -720 {
            diff += 1440;
        }
        if diff > 720 {
            diff -= 1440;
        }
        diff >= -120 && diff <= batas_pulang
    }
}

fn revision(transaction: &Transaction<'_>, domain: &str, key: &str) -> Option<i64> {
    transaction
        .query_row(
            "SELECT server_revision FROM desktop_entity_revision WHERE domain = ? AND entity_key = ?;",
            params![domain, key],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
}

fn rows_as_json(connection: &rusqlite::Connection, sql: &str) -> Result<Value, CommandError> {
    rows_as_json_dengan(connection, sql, [])
}

/// `rows_as_json` dengan nilai lewat placeholder, bukan dirangkai ke SQL (T-59).
fn rows_as_json_dengan<P: rusqlite::Params>(
    connection: &rusqlite::Connection,
    sql: &str,
    nilai: P,
) -> Result<Value, CommandError> {
    let mut statement = connection
        .prepare(sql)
        .map_err(|_| CommandError::internal())?;
    let rows = statement
        .query_map(nilai, |row| row.get::<_, String>(0))
        .map_err(|_| CommandError::internal())?;
    let values = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CommandError::internal())?
        .into_iter()
        .map(|value| serde_json::from_str(&value).unwrap_or(Value::Null))
        .collect();
    Ok(Value::Array(values))
}

#[cfg(test)]
mod rows_as_json_dengan_tests {
    #[test]
    fn nilai_berkutip_tidak_mengubah_kueri() {
        let c = rusqlite::Connection::open_in_memory().expect("db");
        c.execute_batch(
            "CREATE TABLE t (tanggal TEXT, nama TEXT);
             INSERT INTO t VALUES ('2026-11-01', 'Budi'), ('2026-11-02', 'Ani');",
        )
        .expect("isi");
        let sql = "SELECT json_object('nama', nama) FROM t WHERE tanggal BETWEEN ?1 AND ?2 AND (?3 = '' OR nama LIKE '%' || ?3 || '%');";
        let semua = super::rows_as_json_dengan(&c, sql, rusqlite::params!["2026-11-01", "2026-11-02", ""]).expect("kueri");
        assert_eq!(semua.as_array().map(Vec::len), Some(2));
        let suntik = super::rows_as_json_dengan(&c, sql, rusqlite::params!["2026-11-01' OR '1'='1", "2026-11-02", "x' OR '1'='1"]).expect("kueri");
        assert_eq!(suntik.as_array().map(Vec::len), Some(0));
    }
}

pub fn list_corrections(state: &DesktopState, filter: &Value) -> Result<Value, CommandError> {
    let connection = storage::database(&state.data_dir)?;
    let date = text(filter, "tanggal").replace("'", "''");
    let employee = text(filter, "id_karyawan").replace("'", "''");
    let kini_koreksi = super::hris::divisi_kini("divisi");
    rows_as_json(
        &connection,
        &format!(
            r#"
      SELECT json_object(
        'id_koreksi', id_koreksi, 'id_referensi', id_referensi,
        'tanggal', tanggal, 'id_karyawan', id_karyawan, 'nama', nama,
        'divisi', {kini_koreksi}, 'jenis_koreksi', jenis_koreksi,
        'jam_koreksi', COALESCE(jam_koreksi, ''),
        'keterangan_admin', COALESCE(keterangan_admin, ''),
        'status_proses', status_proses, 'timestamp', timestamp,
        'kode_operator', kode_operator
      ) FROM koreksi_admin
      WHERE ('{date}' = '' OR tanggal = '{date}')
        AND ('{employee}' = '' OR id_karyawan = '{employee}')
      ORDER BY id_koreksi DESC;
      "#
        ),
    )
}

/// Import berhasil sebelumnya yang isinya sama persis. Kembar dengan
/// `SQL_IMPORT_KEMBAR` di `src/lib/services/offline-import.ts`.
pub(crate) const SQL_IMPORT_KEMBAR: &str = "SELECT event_key FROM import_offline
  WHERE tanggal = ? AND id_unik = ? AND COALESCE(jam_masuk, '') = ?
    AND COALESCE(jam_pulang, '') = ? AND COALESCE(status_kehadiran, '') = ?
    AND status_proses = 'Sudah Diproses'
  ORDER BY id_import DESC LIMIT 1;";

pub fn list_imports(state: &DesktopState, filter: &Value) -> Result<Value, CommandError> {
    let connection = storage::database(&state.data_dir)?;
    let date = text(filter, "tanggal").replace("'", "''");
    let employee = text(filter, "id_karyawan").replace("'", "''");
    let search = text(filter, "search").replace("'", "''");
    rows_as_json(
        &connection,
        &format!(
            r#"
      SELECT json_object(
        'id_import', id_import, 'event_key', event_key,
        'timestamp_input', timestamp_input, 'tanggal', tanggal,
        'id_unik', id_unik, 'nama', COALESCE(nama, ''),
        'divisi', COALESCE(divisi, ''),
        'jam_masuk', COALESCE(jam_masuk, ''),
        'jam_pulang', COALESCE(jam_pulang, ''),
        'status_kehadiran', COALESCE(status_kehadiran, ''),
        'status_absen', COALESCE(status_absen, ''),
        'keterangan', COALESCE(keterangan, ''),
        'status_proses', status_proses,
        'diproses_pada', COALESCE(diproses_pada, ''),
        'pesan_error', COALESCE(pesan_error, ''),
        'kode_operator', COALESCE(kode_operator, '')
      ) FROM import_offline
      WHERE ('{date}' = '' OR tanggal = '{date}')
        AND ('{employee}' = '' OR id_unik = '{employee}')
        AND ('{search}' = '' OR id_unik LIKE '%{search}%' OR nama LIKE '%{search}%')
      ORDER BY id_import DESC;
      "#
        ),
    )
}

fn attendance_json(transaction: &Transaction<'_>, session_id: &str) -> Result<Value, CommandError> {
    let value: String = transaction
        .query_row(
            r#"
      SELECT json_object(
        'tanggal', tanggal, 'id_karyawan', id_karyawan, 'nama', nama,
        'kelas_divisi', kelas_divisi, 'jam_masuk', COALESCE(jam_masuk, ''),
        'jam_pulang', COALESCE(jam_pulang, ''), 'status_kehadiran', status_kehadiran,
        'status_absen', status_absen, 'keterangan', COALESCE(keterangan, ''),
        'sumber', sumber, 'update_terakhir', update_terakhir,
        'menit_terlambat', menit_terlambat, 'menit_datang_awal', menit_datang_awal,
        'jam_kerja', jam_kerja, 'lembur', lembur, 'jam_kerja_kurang', jam_kerja_kurang,
        'id_shift', id_shift, 'bulan', bulan, 'tahun', tahun, 'id_sesi', id_sesi,
        'mode_tugas', mode_tugas, 'id_backup', COALESCE(id_backup, ''),
        'id_karyawan_asal', COALESCE(id_karyawan_asal, ''),
        'tanggal_tugas', COALESCE(tanggal_tugas, '')
      ) FROM absensi_harian WHERE id_sesi = ?;
      "#,
            [session_id],
            |row| row.get(0),
        )
        .map_err(|_| CommandError::internal())?;
    serde_json::from_str(&value).map_err(|_| CommandError::internal())
}

pub fn create_correction(
    state: &DesktopState,
    draft: &Value,
    operator: &str,
) -> Result<Value, CommandError> {
    const TYPES: &[&str] = &[
        "Sakit",
        "Izin",
        "Dispen",
        "Alfa",
        "Lupa Absen Masuk",
        "Lupa Absen Pulang",
        "Kendala Sistem - Jam Masuk",
        "Kendala Sistem - Jam Pulang",
        "Terlambat",
    ];
    let date_raw = text(draft, "tanggal");
    let date = normalize_date(&date_raw);
    let employee_key = text(draft, "id_karyawan");
    let correction_type = text(draft, "jenis_koreksi");
    let correction_time = text(draft, "jam_koreksi");
    let needs_time = !matches!(correction_type, "Sakit" | "Izin" | "Dispen" | "Alfa");
    let explicit_shift = read_explicit_shift(draft);
    if date.len() != 10
        || employee_key.is_empty()
        || !TYPES.contains(&correction_type)
        || (needs_time && correction_time.is_empty())
        || (!correction_time.is_empty() && !is_clock(correction_time, false))
        || text(draft, "keterangan_admin").chars().count() > 500
    {
        return Err(CommandError::new(
            "OPERATIONAL_VALIDATION_FAILED",
            "Data Koreksi Admin tidak valid.",
        ));
    }
    let client_id = sync::ensure_client_id(state)?;
    let event_id = sync::new_event_id(&client_id, "correction", "create");
    let reference = format!(
        "KOR-{}-{}",
        date.replace('-', ""),
        event_id
            .chars()
            .skip(4)
            .take(12)
            .collect::<String>()
            .to_uppercase()
    );
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;
    let employee = transaction
        .query_row(
            "SELECT id_unik, nama, divisi, id_shift FROM master_data WHERE id_unik = ? OR kode_karyawan = ? LIMIT 1;",
            params![employee_key, employee_key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?
        .ok_or_else(|| CommandError::new("OPERATIONAL_NOT_FOUND", "Karyawan tidak ditemukan."))?;
    let (employee_id, name, division, normal_shift) = employee;
    if let Some(id_shift) = explicit_shift {
        if !shift_exists(&transaction, id_shift)? {
            return Err(CommandError::new(
                "OPERATIONAL_NOT_FOUND",
                format!("Shift #{id_shift} tidak ditemukan."),
            ));
        }
    }

    let backup: Option<(String, String, String, i64)> = transaction
        .query_row(
            "SELECT id_backup, id_karyawan_asal, id_karyawan_pengganti, id_shift_backup FROM backup_karyawan WHERE tanggal_tugas = ? AND status_tugas = 'Aktif' AND (id_karyawan_asal = ? OR id_karyawan_pengganti = ?) LIMIT 1;",
            params![date, employee_id, employee_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    if backup.as_ref().is_some_and(|b| b.1 == employee_id) {
        return Err(CommandError::new(
            "OPERATIONAL_CONFLICT",
            "Koreksi ditolak: Karyawan sedang digantikan oleh karyawan lain.",
        ));
    }

    let (mode, backup_id, original_id, shift_id, session_id) = if let Some(b) = backup {
        let backup_shift_id = b.3;
        let explicit_mode = text(draft, "mode_tugas");

        let (m, b_id, o_id, s_id) = if explicit_mode == "PENGGANTI"
            || explicit_shift == Some(backup_shift_id)
        {
            ("PENGGANTI".to_owned(), b.0, b.1, backup_shift_id)
        } else if explicit_mode == "NORMAL" || explicit_shift.is_some() {
            (
                "NORMAL".to_owned(),
                String::new(),
                String::new(),
                explicit_shift.unwrap_or(normal_shift),
            )
        } else {
            let backup_shift_cfg: Option<(String, String, i64, i64, i64, i64)> = transaction
                .query_row(
                    "SELECT jam_masuk, jam_pulang, awal_absen_menit, batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit FROM tbl_shift WHERE id_shift = ?;",
                    [backup_shift_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                ).optional().unwrap_or(None);
            let normal_shift_cfg: Option<(String, String, i64, i64, i64, i64)> = transaction
                .query_row(
                    "SELECT jam_masuk, jam_pulang, awal_absen_menit, batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit FROM tbl_shift WHERE id_shift = ?;",
                    [normal_shift],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                ).optional().unwrap_or(None);

            let is_in = matches!(
                correction_type,
                "Lupa Absen Masuk" | "Kendala Sistem - Jam Masuk" | "Terlambat"
            );

            let matches_backup = backup_shift_cfg
                .as_ref()
                .map(|s| {
                    time_matches_shift_window(
                        correction_time,
                        &s.0,
                        &s.1,
                        is_in,
                        s.2,
                        s.3,
                        s.4,
                        s.5,
                    )
                })
                .unwrap_or(false);

            let matches_normal = normal_shift_cfg
                .as_ref()
                .map(|s| {
                    time_matches_shift_window(
                        correction_time,
                        &s.0,
                        &s.1,
                        is_in,
                        s.2,
                        s.3,
                        s.4,
                        s.5,
                    )
                })
                .unwrap_or(false);

            if matches_backup && !matches_normal {
                ("PENGGANTI".to_owned(), b.0, b.1, backup_shift_id)
            } else {
                (
                    "NORMAL".to_owned(),
                    String::new(),
                    String::new(),
                    normal_shift,
                )
            }
        };
        let s_id_str = if m == "PENGGANTI" {
            format!("{b_id}-PENGGANTI-{employee_id}")
        } else {
            format!("NORMAL-{}-{employee_id}-{s_id}", date.replace('-', ""))
        };
        (m, b_id, o_id, s_id, s_id_str)
    } else {
        let s_id = explicit_shift.unwrap_or(normal_shift);
        (
            "NORMAL".to_owned(),
            String::new(),
            String::new(),
            s_id,
            format!("NORMAL-{}-{employee_id}-{s_id}", date.replace('-', "")),
        )
    };

    let session_exists: bool = transaction
        .query_row(
            "SELECT 1 FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
            [&session_id],
            |_| Ok(true),
        )
        .optional()
        .unwrap_or(None)
        .unwrap_or(false);

    let is_checkout = matches!(
        correction_type,
        "Lupa Absen Pulang" | "Kendala Sistem - Jam Pulang"
    );

    let (mode, backup_id, original_id, mut shift_id, session_id, date) = if !session_exists {
        let unclosed: Option<(String, String, i64, String, String, String)> = transaction
            .query_row(
                "SELECT id_sesi, mode_tugas, id_shift, COALESCE(id_backup, ''), COALESCE(id_karyawan_asal, ''), tanggal FROM absensi_harian WHERE id_karyawan = ? AND tanggal = ? AND ((jam_masuk != '' AND (jam_pulang IS NULL OR jam_pulang = '')) OR ((jam_masuk IS NULL OR jam_masuk = '') AND jam_pulang != '')) LIMIT 1;",
                params![employee_id, &date],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .map_err(|_| CommandError::internal())?;
        if let Some(u) = unclosed {
            (u.1, u.3, u.4, explicit_shift.unwrap_or(u.2), u.0, u.5)
        } else if is_checkout {
            let prev_date: String = transaction
                .query_row("SELECT date(?, '-1 day');", [&date], |row| row.get(0))
                .unwrap_or_else(|_| date.clone());
            let unclosed_yesterday: Option<(String, String, i64, String, String, String)> = transaction
                .query_row(
                    "SELECT id_sesi, mode_tugas, id_shift, COALESCE(id_backup, ''), COALESCE(id_karyawan_asal, ''), tanggal FROM absensi_harian WHERE id_karyawan = ? AND tanggal = ? AND jam_masuk != '' AND (jam_pulang IS NULL OR jam_pulang = '') LIMIT 1;",
                    params![employee_id, &prev_date],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()
                .map_err(|_| CommandError::internal())?;
            if let Some(uy) = unclosed_yesterday {
                (uy.1, uy.3, uy.4, explicit_shift.unwrap_or(uy.2), uy.0, uy.5)
            } else {
                (mode, backup_id, original_id, shift_id, session_id, date)
            }
        } else {
            (mode, backup_id, original_id, shift_id, session_id, date)
        }
    } else {
        (mode, backup_id, original_id, shift_id, session_id, date)
    };

    let previous_update: Option<String> = transaction
        .query_row(
            "SELECT update_terakhir FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
            [&session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;
    let (now, year, month): (String, i64, i64) = transaction.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours'), CAST(substr(?,1,4) AS INTEGER), CAST(substr(?,6,2) AS INTEGER);",
        params![&date, &date], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|_| CommandError::internal())?;
    let months = [
        "Januari",
        "Februari",
        "Maret",
        "April",
        "Mei",
        "Juni",
        "Juli",
        "Agustus",
        "September",
        "Oktober",
        "November",
        "Desember",
    ];
    let month_name = months
        .get(month.saturating_sub(1) as usize)
        .unwrap_or(&"Januari");
    transaction
        .execute(
            r#"
      INSERT INTO absensi_harian (
        id_absensi, tanggal, id_karyawan, nama, kelas_divisi, jam_masuk,
        jam_pulang, status_kehadiran, status_absen, keterangan, sumber,
        update_terakhir, id_shift, bulan, tahun, id_sesi, mode_tugas,
        id_backup, id_karyawan_asal, tanggal_tugas
      ) VALUES (?, ?, ?, ?, ?, '', '', '', '', '-', 'Koreksi Admin', ?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(id_sesi) DO NOTHING;
      "#,
            params![
                sync::new_local_id(),
                &date,
                employee_id,
                name,
                division,
                now,
                shift_id,
                month_name,
                year,
                session_id,
                mode,
                backup_id,
                original_id,
                if mode == "PENGGANTI" { &date } else { "" }
            ],
        )
        .map_err(|_| CommandError::internal())?;
    let note = if text(draft, "keterangan_admin").is_empty() {
        correction_type
    } else {
        text(draft, "keterangan_admin")
    };
    let mut late = 0_i64;
    let mut early = 0_i64;
    let scan_kind;
    // (jam_masuk, jam_pulang, normal, istirahat, toleransi, batas_masuk,
    //  awal_absen, batas_pulang, offset_istirahat)
    let mut shift_config: (String, String, i64, i64, i64, i64, i64, i64, i64) = transaction
        .query_row(
            "SELECT jam_masuk, jam_pulang, jam_kerja_normal_menit, istirahat_menit, toleransi_masuk_menit, batas_masuk_menit, awal_absen_menit, batas_pulang_menit, offset_istirahat_mulai FROM tbl_shift WHERE id_shift = ?;",
            [shift_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get::<_, Option<i64>>(6)?.unwrap_or(120), row.get::<_, Option<i64>>(7)?.unwrap_or(240), row.get::<_, Option<i64>>(8)?.unwrap_or(240))),
        )
        .unwrap_or_else(|_| ("07:00".to_owned(), "15:00".to_owned(), 480, 60, 0, 60, 120, 240, 240));

    let to_minutes = |value: &str| {
        let clean = if value.contains(' ') {
            value.split(' ').nth(1).unwrap_or(value)
        } else if value.contains('T') {
            value.split('T').nth(1).unwrap_or(value)
        } else {
            value
        };
        clean
            .split(':')
            .filter_map(|part| part.parse::<i64>().ok())
            .take(2)
            .enumerate()
            .map(|(index, value)| if index == 0 { value * 60 } else { value })
            .sum::<i64>()
    };

    let clean_time = |value: &str| -> String {
        if value.contains(' ') {
            value.split(' ').nth(1).unwrap_or(value).to_owned()
        } else if value.contains('T') {
            value.split('T').nth(1).unwrap_or(value).to_owned()
        } else {
            value.to_owned()
        }
    };

    let is_in_check = matches!(
        correction_type,
        "Lupa Absen Masuk" | "Kendala Sistem - Jam Masuk" | "Terlambat"
    );
    let is_out_check = matches!(
        correction_type,
        "Lupa Absen Pulang" | "Kendala Sistem - Jam Pulang"
    );

    // Smart Shift Detection jika jam koreksi berada di luar shift saat ini dan id_shift tidak dipilih eksplisit
    // Shift fleksibel (00:00-23:59) tidak punya rentang jadwal, jadi jam koreksi
    // apa pun sah. Tanpa pengecualian ini shift karyawan dianggap "tidak cocok"
    // lalu diam-diam dipindahkan ke shift reguler oleh deteksi di bawah.
    let shift_awal_fleksibel = super::time_policy::is_flexible_shift(
        &shift_config.0,
        &shift_config.1,
        shift_config.2,
    );
    if explicit_shift.is_none()
        && (is_in_check || is_out_check)
        && !correction_time.is_empty()
        && !shift_awal_fleksibel
    {
        let user_time = to_minutes(correction_time);
        let fits_current = if is_in_check {
            let shift_in = to_minutes(&shift_config.0);
            let mut diff = user_time - shift_in;
            if diff < -720 {
                diff += 1440;
            }
            if diff > 720 {
                diff -= 1440;
            }
            super::time_policy::is_within_correction_entry_range(
                diff,
                shift_config.6,
                shift_config.5,
                shift_config.4,
                &shift_config.0,
                &shift_config.1,
            )
        } else {
            let shift_out = to_minutes(&shift_config.1);
            let mut diff = user_time - shift_out;
            if diff < -720 {
                diff += 1440;
            }
            if diff > 720 {
                diff -= 1440;
            }
            diff >= -120 && diff <= shift_config.7
        };

        if !fits_current {
            let mut stmt = transaction
                .prepare("SELECT id_shift, jam_masuk, jam_pulang, jam_kerja_normal_menit, istirahat_menit, toleransi_masuk_menit, batas_masuk_menit, awal_absen_menit, batas_pulang_menit, offset_istirahat_mulai FROM tbl_shift ORDER BY id_shift ASC;")
                .map_err(|_| CommandError::internal())?;
            let shifts = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?.unwrap_or(120),
                        r.get::<_, Option<i64>>(8)?.unwrap_or(240),
                        r.get::<_, Option<i64>>(9)?.unwrap_or(240),
                    ))
                })
                .map_err(|_| CommandError::internal())?;

            for s_res in shifts {
                if let Ok(s) = s_res {
                    if super::time_policy::is_flexible_shift(&s.1, &s.2, s.3) {
                        continue;
                    }
                    let s_in = to_minutes(&s.1);
                    let s_out = to_minutes(&s.2);
                    let fits = if is_in_check {
                        let mut diff = user_time - s_in;
                        if diff < -720 {
                            diff += 1440;
                        }
                        if diff > 720 {
                            diff -= 1440;
                        }
                        super::time_policy::is_within_correction_entry_range(
                            diff, s.7, s.6, s.5, &s.1, &s.2,
                        )
                    } else {
                        let mut diff = user_time - s_out;
                        if diff < -720 {
                            diff += 1440;
                        }
                        if diff > 720 {
                            diff -= 1440;
                        }
                        diff >= -120 && diff <= s.8
                    };
                    if fits {
                        shift_id = s.0;
                        shift_config = (s.1, s.2, s.3, s.4, s.5, s.6, s.7, s.8, s.9);
                        break;
                    }
                }
            }
        }
    }

    // shift_config bisa berganti akibat Smart Shift Detection di atas, jadi
    // status fleksibel dihitung ulang dari shift yang benar-benar dipakai.
    let shift_fleksibel = super::time_policy::is_flexible_shift(
        &shift_config.0,
        &shift_config.1,
        shift_config.2,
    );

    if matches!(correction_type, "Sakit" | "Izin" | "Dispen" | "Alfa") {
        scan_kind = correction_type;
        transaction.execute(
            "UPDATE absensi_harian SET jam_masuk = '', jam_pulang = '', status_kehadiran = ?, status_absen = 'Tidak Hadir', keterangan = ?, sumber = 'Koreksi Admin', update_terakhir = ?, menit_terlambat = 0, menit_datang_awal = 0, jam_kerja = 0, lembur = 0, jam_kerja_kurang = 0 WHERE id_sesi = ?;",
            params![correction_type, note, now, session_id],
        ).map_err(|_| CommandError::internal())?;
    } else {
        if is_in_check && !shift_fleksibel {
            let user_in = to_minutes(correction_time);
            let shift_in = to_minutes(&shift_config.0);
            let mut diff = user_in - shift_in;
            if diff < -720 {
                diff += 1440;
            }
            if diff > 720 {
                diff -= 1440;
            }
            if !super::time_policy::is_within_correction_entry_range(
                diff,
                shift_config.6,
                shift_config.5,
                shift_config.4,
                &shift_config.0,
                &shift_config.1,
            ) {
                return Err(CommandError::new(
                    "OPERATIONAL_VALIDATION_FAILED",
                    format!(
                        "Jam masuk ({correction_time}) di luar rentang jadwal Shift {shift_id} (Jam Masuk: {}).",
                        shift_config.0
                    ),
                ));
            }
        } else if is_out_check && !shift_fleksibel {
            let user_out = to_minutes(correction_time);
            let shift_out = to_minutes(&shift_config.1);
            let mut diff = user_out - shift_out;
            if diff < -720 {
                diff += 1440;
            }
            if diff > 720 {
                diff -= 1440;
            }
            if diff < -120 || diff > shift_config.7 {
                return Err(CommandError::new(
                    "OPERATIONAL_VALIDATION_FAILED",
                    format!(
                        "Jam pulang ({correction_time}) di luar rentang jadwal Shift {shift_id} (Jam Pulang: {}).",
                        shift_config.1
                    ),
                ));
            }
        }

        let (current_in, current_out, current_late, current_early): (String, String, i64, i64) = transaction
            .query_row(
                "SELECT COALESCE(jam_masuk, ''), COALESCE(jam_pulang, ''), COALESCE(menit_terlambat, 0), COALESCE(menit_datang_awal, 0) FROM absensi_harian WHERE id_sesi = ?;",
                [&session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap_or_default();

        let shift_start_min = to_minutes(&shift_config.0);
        let shift_end_min = to_minutes(&shift_config.1);
        let is_overnight_shift = shift_end_min < shift_start_min;

        let next_date: String = transaction
            .query_row("SELECT date(?, '+1 day');", [&date], |row| row.get(0))
            .unwrap_or_else(|_| date.clone());

        let check_in = if matches!(
            correction_type,
            "Lupa Absen Masuk" | "Kendala Sistem - Jam Masuk" | "Terlambat"
        ) {
            scan_kind = "Masuk";
            if correction_time.len() == 5 {
                format!("{date} {correction_time}:00")
            } else {
                format!("{date} {correction_time}")
            }
        } else {
            scan_kind = "Pulang";
            current_in.clone()
        };

        let check_out = if matches!(
            correction_type,
            "Lupa Absen Pulang" | "Kendala Sistem - Jam Pulang"
        ) {
            let out_time_min = to_minutes(correction_time);
            let in_time_min = if !check_in.is_empty() {
                Some(to_minutes(&clean_time(&check_in)))
            } else {
                None
            };
            let is_cross_day = match in_time_min {
                Some(in_min) => out_time_min < in_min,
                None => is_overnight_shift && out_time_min < shift_start_min,
            };
            let target_date = if is_cross_day { &next_date } else { &date };
            if correction_time.len() == 5 {
                format!("{target_date} {correction_time}:00")
            } else {
                format!("{target_date} {correction_time}")
            }
        } else if !current_out.is_empty() {
            let out_time_min = to_minutes(&clean_time(&current_out));
            let in_time_min = if !check_in.is_empty() {
                Some(to_minutes(&clean_time(&check_in)))
            } else {
                None
            };
            let is_cross_day = match in_time_min {
                Some(in_min) => out_time_min < in_min,
                None => is_overnight_shift && out_time_min < shift_start_min,
            };
            let target_date = if is_cross_day { &next_date } else { &date };
            let raw_time = clean_time(&current_out);
            format!("{target_date} {raw_time}")
        } else {
            String::new()
        };

        let has_check_in = !check_in.is_empty();
        let has_check_out = !check_out.is_empty();

        let mut duration = None;
        if has_check_in && has_check_out {
            let in_min = to_minutes(&clean_time(&check_in));
            let out_min = to_minutes(&clean_time(&check_out));
            let total_presence = if out_min < in_min || is_overnight_shift {
                if out_min < in_min {
                    (out_min + 1440) - in_min
                } else if check_out.starts_with(&next_date)
                    && check_in.starts_with(&date)
                    && next_date != date
                {
                    (out_min + 1440) - in_min
                } else {
                    out_min - in_min
                }
            } else {
                (out_min - in_min).max(0)
            };
            duration = Some(total_presence.max(0));
        }

        let recalc = super::time_policy::recalculate_from_clock(
            has_check_in.then(|| to_minutes(&clean_time(&check_in))),
            duration,
            &super::time_policy::ClockRules {
                start: &shift_config.0,
                end: &shift_config.1,
                normal_work_minutes: shift_config.2,
                break_minutes: shift_config.3,
                break_offset_minutes: shift_config.8,
            },
        );
        if scan_kind == "Pulang" {
            // Koreksi jam pulang tidak mengubah kapan karyawannya masuk.
            late = if has_check_in { current_late } else { 0 };
            early = if has_check_in { current_early } else { 0 };
        } else {
            late = recalc.late_minutes;
            early = recalc.early_minutes;
        }
        let worked = recalc.work_minutes;
        let overtime = recalc.overtime_minutes;
        let shortage = recalc.shortage_minutes;

        let record_status = if has_check_in && has_check_out {
            "Lengkap"
        } else if has_check_in {
            "Belum Pulang"
        } else {
            "Perlu Verifikasi"
        };

        transaction.execute(
            "UPDATE absensi_harian SET jam_masuk = ?, jam_pulang = ?, status_kehadiran = 'Hadir', status_absen = ?, keterangan = ?, sumber = 'Koreksi Admin', update_terakhir = ?, menit_terlambat = ?, menit_datang_awal = ?, jam_kerja = ?, lembur = ?, jam_kerja_kurang = ? WHERE id_sesi = ?;",
            params![check_in, check_out, record_status, note, now, late, early, worked, overtime, shortage, session_id],
        ).map_err(|_| CommandError::internal())?;
    }

    let correction_id = sync::new_local_id();
    transaction.execute(
        "INSERT INTO koreksi_admin (id_koreksi, id_referensi, tanggal, id_karyawan, nama, divisi, jenis_koreksi, jam_koreksi, keterangan_admin, status_proses, timestamp, kode_operator) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'Sudah Diproses', ?, ?);",
        params![correction_id, reference, &date, employee_id, name, division, correction_type, correction_time, note, now, operator],
    ).map_err(|_| CommandError::internal())?;
    let log_late = if scan_kind == "Masuk" { late } else { 0 };
    let log_early = if scan_kind == "Masuk" { early } else { 0 };
    let log = json!({
        "timestamp_scan": now, "tanggal_kerja": &date,
        "jam_scan": if correction_time.is_empty() { "00:00:00" } else { correction_time },
        "id_karyawan": employee_id, "nama": name, "divisi": division,
        "jenis_scan": scan_kind, "status_proses": "Berhasil",
        "sumber_data": "Koreksi Admin", "catatan_sistem": format!("Koreksi Admin - {correction_type}"),
        "keterangan": note, "menit_terlambat": log_late, "menit_datang_awal": log_early,
        "id_referensi": if mode == "PENGGANTI" { &backup_id } else { &reference }, "kode_operator": operator,
    });
    transaction.execute(
        "DELETE FROM log_scan WHERE tanggal_kerja = ? AND id_karyawan = ? AND jenis_scan = ? AND sumber_data = 'Koreksi Admin' AND COALESCE(id_referensi, '') = ?;",
        params![&date, employee_id, &scan_kind, if mode == "PENGGANTI" { &backup_id } else { &reference }],
    ).map_err(|_| CommandError::internal())?;
    let local_log_id = sync::new_local_id();
    transaction.execute(
        "INSERT INTO log_scan (id_log, timestamp_scan, tanggal_kerja, jam_scan, id_karyawan, nama, divisi, jenis_scan, status_proses, sumber_data, catatan_sistem, keterangan, menit_terlambat, menit_datang_awal, id_referensi, kode_operator) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'Berhasil', 'Koreksi Admin', ?, ?, ?, ?, ?, ?);",
        params![local_log_id, text(&log, "timestamp_scan"), &date, text(&log, "jam_scan"), employee_id, name, division, scan_kind, text(&log, "catatan_sistem"), note, late, early, if mode == "PENGGANTI" { &backup_id } else { &reference }, operator],
    ).map_err(|_| CommandError::internal())?;

    let attendance = attendance_json(&transaction, &session_id)?;
    let correction = json!({
        "id_referensi": reference, "tanggal": &date, "id_karyawan": employee_id,
        "nama": name, "divisi": division, "jenis_koreksi": correction_type,
        "jam_koreksi": correction_time, "keterangan_admin": note,
        "status_proses": "Sudah Diproses", "timestamp": now, "kode_operator": operator,
    });

    sync::enqueue(
        &transaction,
        &client_id,
        "correction",
        "create",
        &reference,
        &json!({ "correction": correction, "attendance": attendance, "attendanceBaseUpdatedAt": previous_update, "log": log }),
        None,
    )?;
    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(
        json!({ "sukses": true, "pesan": format!("Koreksi admin '{correction_type}' untuk {name} ({employee_id}) berhasil diproses."), "id_referensi": reference }),
    )
}

pub fn list_backups(state: &DesktopState, filter: &Value) -> Result<Value, CommandError> {
    let connection = storage::database(&state.data_dir)?;
    let date = text(filter, "tanggal").replace("'", "''");
    let status = text(filter, "status_tugas").replace("'", "''");
    let kini_asal = super::hris::divisi_kini("divisi_asal");
    let kini_pengganti = super::hris::divisi_kini("divisi_pengganti");
    rows_as_json(
        &connection,
        &format!(
            r#"
      SELECT json_object(
        'id_backup', id_backup, 'tanggal_tugas', tanggal_tugas,
        'id_karyawan_asal', id_karyawan_asal, 'nama_karyawan_asal', nama_karyawan_asal,
        'divisi_asal', {kini_asal}, 'id_shift_asal', id_shift_asal,
        'id_karyawan_pengganti', id_karyawan_pengganti,
        'nama_karyawan_pengganti', nama_karyawan_pengganti,
        'divisi_pengganti', {kini_pengganti},
        'id_shift_normal_pengganti', id_shift_normal_pengganti,
        'id_shift_backup', id_shift_backup, 'alasan_backup', COALESCE(alasan_backup, ''),
        'status_tugas', status_tugas, 'kode_operator', kode_operator,
        'waktu_input', waktu_input, 'catatan', COALESCE(catatan, ''),
        'waktu_dibatalkan', COALESCE(waktu_dibatalkan, ''),
        'operator_pembatalan', COALESCE(operator_pembatalan, '')
      ) FROM backup_karyawan WHERE ('{date}' = '' OR tanggal_tugas = '{date}')
        AND ('{status}' = '' OR status_tugas = '{status}') ORDER BY waktu_input DESC;
    "#
        ),
    )
}

/// Selaraskan `master_data.status_backup` dengan penugasan backup yang aktif.
///
/// Kolom ini dibaca filter "Karyawan Utama / Backup" di layar Karyawan, tetapi
/// sebelumnya tidak pernah ditulis sama sekali — sehingga filternya tidak
/// pernah cocok dan tampak mati di Desktop maupun Mobile.
fn selaraskan_status_backup(
    transaction: &Transaction<'_>,
    client_id: &str,
    employee_id: &str,
) -> Result<(), CommandError> {
    let changed = transaction
        .execute(
            r#"
        UPDATE master_data
        SET status_backup = CASE
            WHEN EXISTS(
                SELECT 1 FROM backup_karyawan
                WHERE id_karyawan_pengganti = ?1 AND status_tugas = 'Aktif'
            ) THEN 'BACKUP' ELSE 'NORMAL' END
        WHERE id_unik = ?1
          AND COALESCE(status_backup, 'NORMAL') <> CASE
            WHEN EXISTS(
                SELECT 1 FROM backup_karyawan
                WHERE id_karyawan_pengganti = ?1 AND status_tugas = 'Aktif'
            ) THEN 'BACKUP' ELSE 'NORMAL' END;
        "#,
            params![employee_id],
        )
        .map_err(|_| CommandError::internal())?;
    if changed == 0 {
        return Ok(());
    }
    sync::enqueue_employee_snapshot(transaction, client_id, employee_id)
}

pub fn create_backup(
    state: &DesktopState,
    draft: &Value,
    operator: &str,
) -> Result<Value, CommandError> {
    let date_raw = text(draft, "tanggal_tugas");
    let date = normalize_date(&date_raw);
    let original_key = text(draft, "id_karyawan_asal");
    let replacement_key = text(draft, "id_karyawan_pengganti");
    let backup_shift = draft
        .get("id_shift_backup")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    if date.len() != 10
        || original_key.is_empty()
        || replacement_key.is_empty()
        || backup_shift == 0
    {
        return Err(CommandError::new(
            "OPERATIONAL_VALIDATION_FAILED",
            "Data penugasan backup tidak valid.",
        ));
    }

    let client_id = sync::ensure_client_id(state)?;
    let event_id = sync::new_event_id(&client_id, "backup", "create");
    let id = format!(
        "BCK-{}-{}",
        date.replace('-', ""),
        event_id
            .chars()
            .skip(4)
            .take(10)
            .collect::<String>()
            .to_uppercase()
    );
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;
    let employee = |key: &str| -> Result<(String, String, String, i64), CommandError> {
        transaction.query_row(
            "SELECT id_unik, nama, divisi, id_shift FROM master_data WHERE (id_unik = ? OR kode_karyawan = ?) AND status_aktif = 'Aktif' LIMIT 1;",
            params![key, key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional().map_err(|_| CommandError::internal())?.ok_or_else(|| CommandError::new("OPERATIONAL_NOT_FOUND", "Karyawan tidak ditemukan atau nonaktif."))
    };
    let original = employee(original_key)?;
    let replacement = employee(replacement_key)?;
    if original.0 == replacement.0 {
        return Err(CommandError::new(
            "OPERATIONAL_VALIDATION_FAILED",
            "Karyawan asal dan pengganti tidak boleh sama.",
        ));
    }
    if !shift_exists(&transaction, backup_shift)? {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            format!("Shift backup #{backup_shift} tidak ditemukan."),
        ));
    }
    // Kembar guard duplikasi `buatPenugasanBackup` di Web.
    let duplikat: Option<String> = transaction
        .query_row(
            "SELECT id_backup FROM backup_karyawan WHERE tanggal_tugas = ? AND id_karyawan_asal = ? AND status_tugas = 'Aktif' LIMIT 1;",
            params![date, original.0],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;
    if let Some(duplikat) = duplikat {
        return Err(CommandError::new(
            "OPERATIONAL_CONFLICT",
            format!(
                "Sudah ada penugasan backup aktif untuk '{}' pada tanggal {date}. (ID: {duplikat})",
                original.1
            ),
        ));
    }
    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CommandError::internal())?;
    let reason = if text(draft, "alasan_backup").is_empty() {
        "Penggantian Shift"
    } else {
        text(draft, "alasan_backup")
    };
    let backup = json!({
        "id_backup": id, "tanggal_tugas": date,
        "id_karyawan_asal": original.0, "nama_karyawan_asal": original.1,
        "divisi_asal": original.2, "id_shift_asal": original.3,
        "id_karyawan_pengganti": replacement.0, "nama_karyawan_pengganti": replacement.1,
        "divisi_pengganti": replacement.2, "id_shift_normal_pengganti": replacement.3,
        "id_shift_backup": backup_shift, "alasan_backup": reason, "status_tugas": "Aktif",
        "kode_operator": operator, "waktu_input": now, "catatan": text(draft, "catatan"),
        "waktu_dibatalkan": "", "operator_pembatalan": "",
    });
    transaction.execute(
        "INSERT INTO backup_karyawan (id_backup, tanggal_tugas, id_karyawan_asal, nama_karyawan_asal, divisi_asal, id_shift_asal, id_karyawan_pengganti, nama_karyawan_pengganti, divisi_pengganti, id_shift_normal_pengganti, id_shift_backup, alasan_backup, status_tugas, kode_operator, waktu_input, catatan) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Aktif', ?, ?, ?);",
        params![id, date, original.0, original.1, original.2, original.3, replacement.0, replacement.1, replacement.2, replacement.3, backup_shift, reason, operator, now, text(draft, "catatan")],
    ).map_err(|error| CommandError::new("OPERATIONAL_CONFLICT", format!("Penugasan backup tidak dapat disimpan: {error}")))?;
    sync::enqueue(
        &transaction,
        &client_id,
        "backup",
        "create",
        &id,
        &json!({ "backup": backup }),
        None,
    )?;
    selaraskan_status_backup(&transaction, &client_id, &replacement.0)?;
    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(
        json!({ "sukses": true, "pesan": format!("Penugasan backup {} menggantikan {} berhasil dibuat.", replacement.1, original.1), "id_backup": id }),
    )
}

pub fn cancel_backup(
    state: &DesktopState,
    id: &str,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;
    let current_revision = revision(&transaction, "backup", id);
    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CommandError::internal())?;
    // Pengganti dibaca SEBELUM dibatalkan, karena setelahnya baris tidak lagi
    // berstatus Aktif dan tidak bisa ditemukan lewat filter yang sama.
    let pengganti: Option<String> = transaction
        .query_row(
            "SELECT id_karyawan_pengganti FROM backup_karyawan WHERE id_backup = ? AND status_tugas = 'Aktif' LIMIT 1;",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let changed = transaction.execute(
        "UPDATE backup_karyawan SET status_tugas = 'Dibatalkan', waktu_dibatalkan = ?, operator_pembatalan = ? WHERE id_backup = ? AND status_tugas = 'Aktif';",
        params![now, operator, id],
    ).map_err(|_| CommandError::internal())?;
    if changed == 0 {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Penugasan backup aktif tidak ditemukan.",
        ));
    }
    sync::enqueue(
        &transaction,
        &client_id,
        "backup",
        "cancel",
        id,
        &json!({ "id_backup": id, "waktu_dibatalkan": now, "operator_pembatalan": operator }),
        current_revision,
    )?;
    if let Some(pengganti) = pengganti.as_deref() {
        selaraskan_status_backup(&transaction, &client_id, pengganti)?;
    }
    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": format!("Penugasan backup '{id}' berhasil dibatalkan.") }))
}

pub fn delete_backup(
    state: &DesktopState,
    id: &str,
    _operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;
    let current_revision = revision(&transaction, "backup", id);

    let pengganti: Option<String> = transaction
        .query_row(
            "SELECT id_karyawan_pengganti FROM backup_karyawan WHERE id_backup = ? AND status_tugas = 'Aktif' LIMIT 1;",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let changed = transaction
        .execute(
            "DELETE FROM backup_karyawan WHERE id_backup = ?;",
            params![id],
        )
        .map_err(|_| CommandError::internal())?;
    if changed == 0 {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Penugasan backup tidak ditemukan.",
        ));
    }

    sync::enqueue(
        &transaction,
        &client_id,
        "backup",
        "delete",
        id,
        &json!({ "id_backup": id }),
        current_revision,
    )?;

    if let Some(pengganti) = pengganti.as_deref() {
        selaraskan_status_backup(&transaction, &client_id, pengganti)?;
    }

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": format!("Penugasan backup '{id}' berhasil dihapus.") }))
}

/// Baris Hadir yang tanggal atau jam masuknya belum terjadi ditolak: shift
/// malam yang diimpor pagi hari dengan tanggal pagi itu membuat sesi terbuka
/// yang tidak pernah cocok dengan scan pulang. Jam berformat HH:mm[:ss] dua
/// digit (sudah lolos `is_clock`). Kembar `periksaWaktuImport`.
fn periksa_waktu_import(
    tanggal: &str,
    jam_masuk: &str,
    hari_ini: &str,
    jam_sekarang: &str,
) -> Option<String> {
    if tanggal > hari_ini {
        return Some(format!(
            "Tanggal {tanggal} belum terjadi; absensi berjam hanya boleh untuk hari ini atau sebelumnya."
        ));
    }
    let masuk = jam_masuk.get(..5).unwrap_or("");
    if tanggal == hari_ini && !masuk.is_empty() && masuk > jam_sekarang {
        return Some(format!(
            "Jam masuk {masuk} pada {tanggal} belum terjadi. Untuk shift malam, isi tanggal hari shift dimulai."
        ));
    }
    None
}

pub fn import_offline(
    state: &DesktopState,
    rows: &[Value],
    operator: &str,
) -> Result<Value, CommandError> {
    if rows.is_empty() || rows.len() > 500 {
        return Err(CommandError::new(
            "OPERATIONAL_VALIDATION_FAILED",
            "Import harus berisi 1 sampai 500 baris.",
        ));
    }
    let detik_wib = storage::now_epoch_seconds() + 7 * 3600;
    let hari_ini = super::time_policy::wib_date_from_epoch(storage::now_epoch_seconds());
    let jam_sekarang = format!(
        "{:02}:{:02}",
        detik_wib.rem_euclid(86_400) / 3600,
        detik_wib.rem_euclid(3600) / 60
    );
    let client_id = sync::ensure_client_id(state)?;
    let mut results = Vec::new();
    for row in rows {
        let date_raw = text(row, "tanggal");
        let date = normalize_date(&date_raw);
        let employee_key = text(row, "id_unik");
        let attendance_status = match text(row, "status_kehadiran") {
            "" => "Hadir",
            value => value,
        };
        // Sakit/Izin/Dispen/Alfa tidak punya jam kerja: jam yang ikut terkirim
        // dibuang supaya tidak menjadi jam kerja dan lembur di payroll.
        let tidak_hadir = attendance_status != "Hadir";
        let (check_in_time, check_out_time) = if tidak_hadir {
            ("", "")
        } else {
            (text(row, "jam_masuk"), text(row, "jam_pulang"))
        };
        let record_status_input = text(row, "status_absen");
        let event_id = sync::new_event_id(&client_id, "offline-import", "row");
        let event_key = format!(
            "IMP-{}",
            event_id
                .chars()
                .skip(4)
                .take(16)
                .collect::<String>()
                .to_uppercase()
        );
        let mut connection = storage::database(&state.data_dir)?;
        let transaction = connection
            .transaction()
            .map_err(|_| CommandError::internal())?;
        let process = (|| -> Result<Value, CommandError> {
            if date.len() != 10
                || employee_key.is_empty()
                || (!tidak_hadir && check_in_time.is_empty() && check_out_time.is_empty())
                || (!check_in_time.is_empty() && !is_clock(check_in_time, true))
                || (!check_out_time.is_empty() && !is_clock(check_out_time, true))
            {
                return Err(CommandError::new(
                    "OPERATIONAL_VALIDATION_FAILED",
                    "Tanggal, ID, atau jam import tidak valid.",
                ));
            }
            if !STATUS_KEHADIRAN_IMPORT.contains(&attendance_status) {
                return Err(CommandError::new(
                    "OPERATIONAL_VALIDATION_FAILED",
                    format!("Status kehadiran '{attendance_status}' tidak dikenal."),
                ));
            }
            if !record_status_input.is_empty()
                && !STATUS_ABSEN_IMPORT.contains(&record_status_input)
            {
                return Err(CommandError::new(
                    "OPERATIONAL_VALIDATION_FAILED",
                    format!("Status absen '{record_status_input}' tidak dikenal."),
                ));
            }
            if !tidak_hadir {
                if let Some(pesan) =
                    periksa_waktu_import(&date, check_in_time, &hari_ini, &jam_sekarang)
                {
                    return Err(CommandError::new("OPERATIONAL_VALIDATION_FAILED", pesan));
                }
            }
            let employee = transaction
                .query_row(
                    "SELECT id_unik, nama, divisi, id_shift FROM master_data WHERE (id_unik = ? OR kode_karyawan = ?) AND status_aktif = 'Aktif' LIMIT 1;",
                    params![employee_key, employee_key],
                    |result| Ok((result.get::<_, String>(0)?, result.get::<_, String>(1)?, result.get::<_, String>(2)?, result.get::<_, i64>(3)?)),
                )
                .optional()
                .map_err(|_| CommandError::internal())?
                .ok_or_else(|| CommandError::new("OPERATIONAL_NOT_FOUND", "Karyawan tidak ditemukan atau nonaktif."))?;
            let (id, default_name, default_division, normal_shift) = employee;
            let name = if text(row, "nama").is_empty() {
                default_name
            } else {
                text(row, "nama").to_owned()
            };
            let division = if text(row, "divisi").is_empty() {
                default_division
            } else {
                text(row, "divisi").to_owned()
            };
            let backup: Option<(String, String, String, i64)> = transaction
                .query_row(
                    "SELECT id_backup, id_karyawan_asal, id_karyawan_pengganti, id_shift_backup FROM backup_karyawan WHERE tanggal_tugas = ? AND status_tugas = 'Aktif' AND (id_karyawan_asal = ? OR id_karyawan_pengganti = ?) LIMIT 1;",
                    params![&date, id, id],
                    |result| Ok((result.get::<_, String>(0)?, result.get::<_, String>(1)?, result.get::<_, String>(2)?, result.get::<_, i64>(3)?)),
                )
                .optional()
                .map_err(|_| CommandError::internal())?;

            if backup.as_ref().is_some_and(|value| value.1 == id) {
                return Err(CommandError::new(
                    "OPERATIONAL_CONFLICT",
                    "Import ditolak karena karyawan sedang digantikan.",
                ));
            }

            let (mode, backup_id, original_id, shift_id, session_id) = if let Some(b) = backup {
                let backup_shift_id = b.3;
                let explicit_shift = read_explicit_shift(row);
                let explicit_mode = text(row, "mode_tugas");

                let (m, b_id, o_id, s_id) = if explicit_mode == "PENGGANTI"
                    || explicit_shift == Some(backup_shift_id)
                {
                    ("PENGGANTI".to_owned(), b.0, b.1, backup_shift_id)
                } else if explicit_mode == "NORMAL" || explicit_shift == Some(normal_shift) {
                    (
                        "NORMAL".to_owned(),
                        String::new(),
                        String::new(),
                        normal_shift,
                    )
                } else {
                    let backup_shift_cfg: Option<(String, String, i64, i64, i64, i64)> = transaction
                        .query_row(
                            "SELECT jam_masuk, jam_pulang, awal_absen_menit, batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit FROM tbl_shift WHERE id_shift = ?;",
                            [backup_shift_id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                        ).optional().unwrap_or(None);
                    let normal_shift_cfg: Option<(String, String, i64, i64, i64, i64)> = transaction
                        .query_row(
                            "SELECT jam_masuk, jam_pulang, awal_absen_menit, batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit FROM tbl_shift WHERE id_shift = ?;",
                            [normal_shift],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                        ).optional().unwrap_or(None);

                    let check_time = if !check_in_time.is_empty() {
                        &check_in_time
                    } else {
                        &check_out_time
                    };
                    let is_in = !check_in_time.is_empty();

                    let matches_backup = backup_shift_cfg
                        .as_ref()
                        .map(|s| {
                            time_matches_shift_window(
                                check_time, &s.0, &s.1, is_in, s.2, s.3, s.4, s.5,
                            )
                        })
                        .unwrap_or(false);

                    let matches_normal = normal_shift_cfg
                        .as_ref()
                        .map(|s| {
                            time_matches_shift_window(
                                check_time, &s.0, &s.1, is_in, s.2, s.3, s.4, s.5,
                            )
                        })
                        .unwrap_or(false);

                    if matches_backup && !matches_normal {
                        ("PENGGANTI".to_owned(), b.0, b.1, backup_shift_id)
                    } else {
                        (
                            "NORMAL".to_owned(),
                            String::new(),
                            String::new(),
                            normal_shift,
                        )
                    }
                };
                let s_id_str = if m == "PENGGANTI" {
                    format!("{b_id}-PENGGANTI-{id}")
                } else {
                    format!("NORMAL-{}-{id}-{s_id}", date.replace('-', ""))
                };
                (m, b_id, o_id, s_id, s_id_str)
            } else {
                (
                    "NORMAL".to_owned(),
                    String::new(),
                    String::new(),
                    normal_shift,
                    format!("NORMAL-{}-{id}-{normal_shift}", date.replace('-', "")),
                )
            };

            let existing_row: Option<(String, String, i64, String, String, Option<String>, Option<String>)> = transaction
                .query_row(
                    "SELECT id_sesi, mode_tugas, id_shift, COALESCE(id_backup, ''), COALESCE(id_karyawan_asal, ''), jam_masuk, jam_pulang FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
                    [&session_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .map_err(|_| CommandError::internal())?;

            let is_checkout_only = check_in_time.is_empty() && !check_out_time.is_empty();
            let (mode, backup_id, original_id, shift_id, session_id, existing_row, date) =
                if existing_row.is_none()
                    && (is_checkout_only
                        || (!check_in_time.is_empty() && check_out_time.is_empty()))
                {
                    let unclosed: Option<(String, String, i64, String, String, Option<String>, Option<String>, String)> = transaction
                    .query_row(
                        "SELECT id_sesi, mode_tugas, id_shift, COALESCE(id_backup, ''), COALESCE(id_karyawan_asal, ''), jam_masuk, jam_pulang, tanggal FROM absensi_harian WHERE id_karyawan = ? AND tanggal = ? AND ((jam_masuk != '' AND (jam_pulang IS NULL OR jam_pulang = '')) OR ((jam_masuk IS NULL OR jam_masuk = '') AND jam_pulang != '')) LIMIT 1;",
                        params![id, &date],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
                    )
                    .optional()
                    .map_err(|_| CommandError::internal())?;
                    if let Some(ref u) = unclosed {
                        (
                            u.1.clone(),
                            u.3.clone(),
                            u.4.clone(),
                            u.2,
                            u.0.clone(),
                            Some((
                                u.0.clone(),
                                u.1.clone(),
                                u.2,
                                u.3.clone(),
                                u.4.clone(),
                                u.5.clone(),
                                u.6.clone(),
                            )),
                            u.7.clone(),
                        )
                    } else if is_checkout_only {
                        let prev_date: String = transaction
                            .query_row("SELECT date(?, '-1 day');", [&date], |row| row.get(0))
                            .unwrap_or_else(|_| date.clone());
                        let unclosed_yesterday: Option<(String, String, i64, String, String, Option<String>, Option<String>, String)> = transaction
                        .query_row(
                            "SELECT id_sesi, mode_tugas, id_shift, COALESCE(id_backup, ''), COALESCE(id_karyawan_asal, ''), jam_masuk, jam_pulang, tanggal FROM absensi_harian WHERE id_karyawan = ? AND tanggal = ? AND jam_masuk != '' AND (jam_pulang IS NULL OR jam_pulang = '') LIMIT 1;",
                            params![id, &prev_date],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
                        )
                        .optional()
                        .map_err(|_| CommandError::internal())?;
                        if let Some(ref uy) = unclosed_yesterday {
                            (
                                uy.1.clone(),
                                uy.3.clone(),
                                uy.4.clone(),
                                uy.2,
                                uy.0.clone(),
                                Some((
                                    uy.0.clone(),
                                    uy.1.clone(),
                                    uy.2,
                                    uy.3.clone(),
                                    uy.4.clone(),
                                    uy.5.clone(),
                                    uy.6.clone(),
                                )),
                                uy.7.clone(),
                            )
                        } else {
                            (
                                mode,
                                backup_id,
                                original_id,
                                shift_id,
                                session_id,
                                None,
                                date,
                            )
                        }
                    } else {
                        (
                            mode,
                            backup_id,
                            original_id,
                            shift_id,
                            session_id,
                            None,
                            date,
                        )
                    }
                } else {
                    (
                        mode,
                        backup_id,
                        original_id,
                        shift_id,
                        session_id,
                        existing_row,
                        date,
                    )
                };

            let previous = transaction
                .query_row(
                    "SELECT update_terakhir, sumber FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
                    [&session_id],
                    |result| Ok((result.get::<_, String>(0)?, result.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(|_| CommandError::internal())?;
            if previous
                .as_ref()
                .is_some_and(|value| value.1 == "Koreksi Admin")
            {
                return Err(CommandError::new(
                    "OPERATIONAL_CONFLICT",
                    "Data sudah dikoreksi admin; import tidak boleh menimpa.",
                ));
            }
            let now: String = transaction
                .query_row(
                    "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
                    [],
                    |result| result.get(0),
                )
                .map_err(|_| CommandError::internal())?;

            let existing_in = existing_row
                .as_ref()
                .and_then(|r| r.5.clone())
                .unwrap_or_default();
            let existing_out = existing_row
                .as_ref()
                .and_then(|r| r.6.clone())
                .unwrap_or_default();

            let check_in = if tidak_hadir {
                String::new()
            } else if check_in_time.is_empty() {
                existing_in.clone()
            } else {
                format!(
                    "{date} {}",
                    if check_in_time.len() == 5 {
                        format!("{check_in_time}:00")
                    } else {
                        check_in_time.to_owned()
                    }
                )
            };

            // (jam_masuk, jam_pulang, normal, istirahat, toleransi, awal_absen,
            //  batas_masuk, batas_pulang, offset_istirahat)
            let shift: (String, String, i64, i64, i64, i64, i64, i64, i64) = transaction
                .query_row(
                    "SELECT jam_masuk, jam_pulang, jam_kerja_normal_menit, istirahat_menit, toleransi_masuk_menit, awal_absen_menit, batas_masuk_menit, batas_pulang_menit, offset_istirahat_mulai FROM tbl_shift WHERE id_shift = ?;",
                    [shift_id],
                    |result| Ok((result.get(0)?, result.get(1)?, result.get(2)?, result.get(3)?, result.get(4)?, result.get(5)?, result.get(6)?, result.get(7)?, result.get::<_, Option<i64>>(8)?.unwrap_or(240))),
                )
                .unwrap_or_else(|_| ("07:00".to_owned(), "15:00".to_owned(), 480, 60, 0, 60, 360, 360, 240));

            let to_min = |val: &str| -> i64 {
                val.split(':')
                    .filter_map(|p| p.parse::<i64>().ok())
                    .take(2)
                    .enumerate()
                    .map(|(idx, v)| if idx == 0 { v * 60 } else { v })
                    .sum()
            };

            let is_overnight_shift = to_min(&shift.1) < to_min(&shift.0);
            let existing_in_clock: String = existing_in.chars().skip(11).take(5).collect();
            let existing_in_clock = existing_in_clock.as_str();
            let out_date: String = if is_overnight_shift
                || (!check_in_time.is_empty()
                    && !check_out_time.is_empty()
                    && check_out_time < check_in_time)
                || (!existing_in_clock.is_empty()
                    && !check_out_time.is_empty()
                    && check_out_time < existing_in_clock)
            {
                transaction
                    .query_row("SELECT date(?, '+1 day');", [&date], |result| result.get(0))
                    .map_err(|_| CommandError::internal())?
            } else {
                date.clone()
            };

            let check_out = if tidak_hadir {
                String::new()
            } else if check_out_time.is_empty() {
                existing_out
            } else {
                format!(
                    "{out_date} {}",
                    if check_out_time.len() == 5 {
                        format!("{check_out_time}:00")
                    } else {
                        check_out_time.to_owned()
                    }
                )
            };

            // Shift fleksibel tidak punya rentang jadwal: seluruh batasnya bernilai
            // 0, sehingga rumus di bawah menolak setiap jam selain jam masuk
            // shift itu sendiri.
            let shift_fleksibel_import =
                super::time_policy::is_flexible_shift(&shift.0, &shift.1, shift.2);

            if attendance_status == "Hadir" && !shift_fleksibel_import {
                if !check_in_time.is_empty() {
                    let user_in = to_min(&check_in_time);
                    let shift_in = to_min(&shift.0);
                    let mut diff = user_in - shift_in;
                    if diff < -720 {
                        diff += 1440;
                    }
                    if diff > 720 {
                        diff -= 1440;
                    }
                    if !super::time_policy::is_within_entry_window(diff, shift.5, shift.6, shift.4) {
                        return Err(CommandError::new(
                            "OPERATIONAL_VALIDATION_FAILED",
                            format!(
                                "Jam masuk ({check_in_time}) di luar rentang jadwal Shift {shift_id} (Jam Masuk: {}).",
                                shift.0
                            ),
                        ));
                    }
                }
                if !check_out_time.is_empty() {
                    let user_out = to_min(&check_out_time);
                    let shift_out = to_min(&shift.1);
                    let mut diff = user_out - shift_out;
                    if diff < -720 {
                        diff += 1440;
                    }
                    if diff > 720 {
                        diff -= 1440;
                    }
                    if diff < -120 || diff > shift.7 {
                        return Err(CommandError::new(
                            "OPERATIONAL_VALIDATION_FAILED",
                            format!(
                                "Jam pulang ({check_out_time}) di luar rentang jadwal Shift {shift_id} (Jam Pulang: {}).",
                                shift.1
                            ),
                        ));
                    }
                }
            }

            let duration: Option<i64> = if !check_in.is_empty() && !check_out.is_empty() {
                Some(
                    transaction
                        .query_row(
                            "SELECT MAX(0, CAST((julianday(?) - julianday(?)) * 1440 AS INTEGER));",
                            params![check_out, check_in],
                            |result| result.get(0),
                        )
                        .unwrap_or_default(),
                )
            } else {
                None
            };
            // Terlambat/datang awal diukur dari Jam Masuk, jam kerja dimulai
            // dari Jam Masuk — rumus yang sama dengan scanner. Shift fleksibel
            // tidak punya jam masuk efektif, sehingga keduanya 0 di sana.
            let recalc = super::time_policy::recalculate_from_clock(
                (!check_in.is_empty()).then(|| to_min(&clean_time(&check_in))),
                duration,
                &super::time_policy::ClockRules {
                    start: &shift.0,
                    end: &shift.1,
                    normal_work_minutes: shift.2,
                    break_minutes: shift.3,
                    break_offset_minutes: shift.8,
                },
            );
            let (late, early, worked) =
                (recalc.late_minutes, recalc.early_minutes, recalc.work_minutes);
            let record_status = if !record_status_input.is_empty() {
                record_status_input
            } else if tidak_hadir {
                "Tidak Hadir"
            } else if !check_in.is_empty() && !check_out.is_empty() {
                "Lengkap"
            } else if !check_in.is_empty() {
                "Belum Pulang"
            } else {
                "Perlu Verifikasi"
            };
            // Import ulang baris yang sama (mis. perangkat lain sudah mengimpornya
            // dan hasilnya sudah tertarik) memakai ulang event lamanya, sehingga
            // log scan dan riwayat import tertimpa, tidak dobel.
            let event_lama: Option<String> = transaction
                .query_row(
                    SQL_IMPORT_KEMBAR,
                    params![&date, id, check_in_time, check_out_time, attendance_status],
                    |result| result.get(0),
                )
                .optional()
                .map_err(|_| CommandError::internal())?;
            let event_key = event_lama.clone().unwrap_or_else(|| event_key.clone());
            let (year, month): (i64, i64) = transaction
                .query_row(
                    "SELECT CAST(substr(?,1,4) AS INTEGER), CAST(substr(?,6,2) AS INTEGER);",
                    params![&date, &date],
                    |result| Ok((result.get(0)?, result.get(1)?)),
                )
                .map_err(|_| CommandError::internal())?;
            let months = [
                "Januari",
                "Februari",
                "Maret",
                "April",
                "Mei",
                "Juni",
                "Juli",
                "Agustus",
                "September",
                "Oktober",
                "November",
                "Desember",
            ];
            transaction.execute(
                "INSERT INTO absensi_harian (id_absensi, tanggal, id_karyawan, nama, kelas_divisi, jam_masuk, jam_pulang, status_kehadiran, status_absen, keterangan, sumber, update_terakhir, menit_terlambat, menit_datang_awal, jam_kerja, lembur, jam_kerja_kurang, id_shift, bulan, tahun, id_sesi, mode_tugas, id_backup, id_karyawan_asal, tanggal_tugas) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Import Offline', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id_sesi) DO UPDATE SET jam_masuk = CASE WHEN excluded.jam_masuk != '' THEN excluded.jam_masuk ELSE absensi_harian.jam_masuk END, jam_pulang = CASE WHEN excluded.jam_pulang != '' THEN excluded.jam_pulang ELSE absensi_harian.jam_pulang END, status_kehadiran = excluded.status_kehadiran, status_absen = excluded.status_absen, keterangan = excluded.keterangan, sumber = 'Import Offline', update_terakhir = excluded.update_terakhir, menit_terlambat = excluded.menit_terlambat, menit_datang_awal = excluded.menit_datang_awal, jam_kerja = excluded.jam_kerja, lembur = excluded.lembur, jam_kerja_kurang = excluded.jam_kerja_kurang;",
                params![sync::new_local_id(), &date, id, name, division, check_in, check_out, attendance_status, record_status, text(row, "keterangan"), now, late, early, worked, recalc.overtime_minutes, recalc.shortage_minutes, shift_id, months.get(month.saturating_sub(1) as usize).unwrap_or(&"Januari"), year, session_id, mode, backup_id, original_id, if mode == "PENGGANTI" { &date } else { "" }],
            ).map_err(|_| CommandError::internal())?;
            let attendance = attendance_json(&transaction, &session_id)?;
            let mut logs = Vec::new();
            // Log hanya untuk jam yang dibawa baris INI; jam warisan sesi dulu
            // ditulis ulang atas nama import ini sehingga log Masuk menjadi ganda.
            // Kembar dengan `processRow` di `offline-import.ts`.
            for (kind, value, dibawa) in [
                ("Masuk", check_in.as_str(), !check_in_time.is_empty()),
                ("Pulang", check_out.as_str(), !check_out_time.is_empty()),
            ] {
                if value.is_empty() || !dibawa {
                    continue;
                }
                let log_late = if kind == "Masuk" { late } else { 0 };
                let log_early = if kind == "Masuk" { early } else { 0 };
                // `timestamp_scan` adalah kapan barisnya DIBUAT, bukan jam
                // kerja yang diimpor. Jam kerjanya tetap tersimpan di
                // `jam_scan` + `tanggal_kerja`. Tanpa ini, import yang
                // dikerjakan hari ini untuk tanggal lampau tampil seolah-olah
                // dibuat pada tanggal lampau itu.
                let log_timestamp = now.clone();
                let log_time = clean_time(value);
                let log = json!({ "timestamp_scan": log_timestamp, "tanggal_kerja": &date, "jam_scan": log_time, "id_karyawan": id, "nama": name, "divisi": division, "jenis_scan": kind, "status_proses": "Berhasil", "sumber_data": "Import Offline", "catatan_sistem": if backup_id.is_empty() { "Import Offline".to_owned() } else { format!("Import Offline sebagai karyawan pengganti. ID Backup: {backup_id}") }, "keterangan": text(row, "keterangan"), "menit_terlambat": log_late, "menit_datang_awal": log_early, "id_referensi": if backup_id.is_empty() { &event_key } else { &backup_id }, "kode_operator": operator });
                transaction.execute("DELETE FROM log_scan WHERE tanggal_kerja = ? AND id_karyawan = ? AND jenis_scan = ? AND sumber_data = 'Import Offline' AND (COALESCE(id_referensi, '') = ? OR COALESCE(id_referensi, '') = ?);", params![&date, id, kind, &backup_id, &event_key]).map_err(|_| CommandError::internal())?;
                transaction.execute("INSERT INTO log_scan (id_log, timestamp_scan, tanggal_kerja, jam_scan, id_karyawan, nama, divisi, jenis_scan, status_proses, sumber_data, catatan_sistem, keterangan, menit_terlambat, menit_datang_awal, id_referensi, kode_operator) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'Berhasil', 'Import Offline', ?, ?, ?, ?, ?, ?);", params![sync::new_local_id(), log_timestamp, &date, log_time, id, name, division, kind, text(&log, "catatan_sistem"), text(row, "keterangan"), log_late, log_early, if backup_id.is_empty() { &event_key } else { &backup_id }, operator]).map_err(|_| CommandError::internal())?;
                logs.push(log);
            }
            let import = json!({ "event_key": event_key, "timestamp_input": now, "tanggal": &date, "id_unik": id, "nama": name, "divisi": division, "jam_masuk": check_in_time, "jam_pulang": check_out_time, "status_kehadiran": attendance_status, "status_absen": record_status, "keterangan": text(row, "keterangan"), "status_proses": "Sudah Diproses", "diproses_pada": now, "pesan_error": "", "kode_operator": operator });
            transaction.execute("INSERT INTO import_offline (id_import, event_key, timestamp_input, tanggal, id_unik, nama, divisi, jam_masuk, jam_pulang, status_kehadiran, status_absen, keterangan, status_proses, diproses_pada, pesan_error, kode_operator) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Sudah Diproses', ?, '', ?) ON CONFLICT(event_key) DO UPDATE SET timestamp_input = excluded.timestamp_input, nama = excluded.nama, divisi = excluded.divisi, status_absen = excluded.status_absen, keterangan = excluded.keterangan, diproses_pada = excluded.diproses_pada, kode_operator = excluded.kode_operator;", params![sync::new_local_id(), event_key, now, &date, id, name, division, check_in_time, check_out_time, attendance_status, record_status, text(row, "keterangan"), now, operator]).map_err(|_| CommandError::internal())?;

            sync::enqueue(
                &transaction,
                &client_id,
                "offline-import",
                "row",
                &event_key,
                &json!({ "import": import, "attendance": attendance, "attendanceBaseUpdatedAt": previous.map(|value| value.0), "logs": logs }),
                None,
            )?;
            Ok(
                json!({ "sukses": true, "pesan": if event_lama.is_some() { format!("Import {id} sudah pernah diimpor; data lamanya diperbarui.") } else { format!("Import {id} berhasil diproses.") }, "eventKey": event_key }),
            )
        })();
        match process {
            Ok(result) => {
                transaction.commit().map_err(|_| CommandError::internal())?;
                results.push(result);
            }
            Err(error) => {
                let _ = transaction.rollback();
                results.push(json!({ "sukses": false, "pesan": error.message }));
            }
        }
    }
    let success = results
        .iter()
        .filter(|value| value.get("sukses").and_then(Value::as_bool) == Some(true))
        .count();
    Ok(
        json!({ "sukses": success > 0, "berhasil": success, "gagal": results.len() - success, "results": results }),
    )
}

/// Cermin persis `REKAP_PER_TANGGAL_SQL` di `src/lib/services/report.ts`: satu
/// karyawan dihitung SEKALI per tanggal walau multi-sesi, hadir = scan masuk yang
/// bukan Alfa ATAU status Hadir/Terlambat, terlambat bila salah satu sesi
/// terlambat, dan Hadir > Sakit/Izin/Dispen > Alfa. Fixture tesnya sama dengan
/// `report.test.ts`.
const REKAP_PER_TANGGAL_SQL: &str = r#"
  SELECT tanggal,
    SUM(CASE WHEN hadir = 1 AND telat = 0 THEN 1 ELSE 0 END) AS tepat_waktu,
    SUM(CASE WHEN hadir = 1 AND telat > 0 THEN 1 ELSE 0 END) AS terlambat,
    SUM(CASE WHEN hadir = 0 AND sakit_izin = 1 THEN 1 ELSE 0 END) AS sakit_izin,
    SUM(CASE WHEN hadir = 0 AND sakit_izin = 0 AND alfa = 1 THEN 1 ELSE 0 END) AS alfa
  FROM (
    SELECT id_karyawan, tanggal,
      MAX(CASE
        WHEN (COALESCE(TRIM(jam_masuk), '') <> ''
              AND COALESCE(status_kehadiran, '') <> 'Alfa')
          OR status_kehadiran IN ('Hadir', 'Terlambat')
        THEN 1 ELSE 0 END) AS hadir,
      MAX(COALESCE(menit_terlambat, 0)) AS telat,
      MAX(CASE WHEN status_kehadiran IN ('Sakit', 'Izin', 'Dispen', 'Dispensasi')
        THEN 1 ELSE 0 END) AS sakit_izin,
      MAX(CASE WHEN status_kehadiran = 'Alfa' THEN 1 ELSE 0 END) AS alfa
    FROM absensi_harian
    WHERE tanggal BETWEEN ? AND ?
    GROUP BY id_karyawan, tanggal
  )
  GROUP BY tanggal
  ORDER BY tanggal;
"#;

fn rekap_per_tanggal(
    connection: &rusqlite::Connection,
    mulai: &str,
    selesai: &str,
) -> Result<Vec<Value>, CommandError> {
    let mut statement = connection
        .prepare(REKAP_PER_TANGGAL_SQL)
        .map_err(|_| CommandError::internal())?;
    let rows = statement
        .query_map(params![mulai, selesai], |row| {
            Ok(json!({
                "tanggal": row.get::<_, String>(0)?,
                "tepat_waktu": row.get::<_, i64>(1)?,
                "terlambat": row.get::<_, i64>(2)?,
                "sakit_izin": row.get::<_, i64>(3)?,
                "alfa": row.get::<_, i64>(4)?,
            }))
        })
        .map_err(|_| CommandError::internal())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| CommandError::internal())
}

/// Senin-Minggu pekan berjalan (WIB). `weekday 0` maju ke Minggu terdekat (hari
/// ini bila sudah Minggu), lalu mundur 6 hari ke Senin. Cermin `getTrenMingguan`.
fn tren_mingguan(connection: &rusqlite::Connection) -> Result<Value, CommandError> {
    let (mulai, selesai, hari_ini): (String, String, String) = connection
        .query_row(
            "SELECT date('now', '+7 hours', 'weekday 0', '-6 days'), date('now', '+7 hours', 'weekday 0'), date('now', '+7 hours');",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|_| CommandError::internal())?;
    Ok(json!({
        "mulai": mulai,
        "hari_ini": hari_ini,
        "hari": rekap_per_tanggal(connection, &mulai, &selesai)?,
    }))
}

/// Kartu KPI dasbor. Hitungannya memakai `rekap_per_tanggal` yang sama dengan
/// tren mingguan, sehingga kartu dan batang hari ini tidak berselisih.
/// Jadwal masuk (wajib, belum absen, libur) dari `get_attendance_audit`, cermin
/// `getDashboardMetrics`.
fn dashboard_metrics(
    state: &DesktopState,
    connection: &rusqlite::Connection,
) -> Result<Value, CommandError> {
    let (total, hari_ini): (i64, String) = connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM master_data WHERE status_aktif = 'Aktif'), date('now', '+7 hours');",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| CommandError::internal())?;
    let rekap = rekap_per_tanggal(connection, &hari_ini, &hari_ini)?;
    let angka = |key: &str| {
        rekap
            .first()
            .and_then(|row| row.get(key))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let terlambat = angka("terlambat");
    let hadir = angka("tepat_waktu") + terlambat;
    let audit = super::operational::get_attendance_audit(state, Some(hari_ini.clone()))?;
    let ringkas = |key: &str| audit["ringkasan"][key].as_i64().unwrap_or(0);
    let wajib = ringkas("wajibAbsen");
    let belum = ringkas("belumScanMasuk") + ringkas("menungguJamAbsen");
    let libur = (ringkas("totalKaryawanAktif") - wajib - ringkas("shiftTidakValid")).max(0);
    let persentase = if wajib > 0 {
        (((hadir as f64) * 100.0 / (wajib as f64)).round() as i64).min(100)
    } else {
        0
    };
    Ok(json!({
        "totalKaryawan": total,
        "hadirHariIni": hadir,
        "terlambatHariIni": terlambat,
        "sakitIzinHariIni": angka("sakit_izin"),
        "alfaHariIni": angka("alfa"),
        "persentaseKehadiran": persentase,
        "wajibAbsenHariIni": wajib,
        "belumAbsenHariIni": belum,
        "liburHariIni": libur,
    }))
}

/// Cermin persis `REKAP_BULANAN_SQL` di `report.ts` (alasannya ditulis di sana).
const REKAP_BULANAN_SQL: &str = concat!(
    r#"
  SELECT id_karyawan, MAX(nama) AS nama, MAX(divisi) AS divisi,
    SUM(hadir) AS totalHadir,
    SUM(menit) AS totalTerlambat,
    SUM(CASE WHEN hadir = 1 AND telat > 0 THEN 1 ELSE 0 END) AS frekuensiTelat,
    SUM(CASE WHEN hadir = 0 AND (ajuan = 'Sakit' OR (ajuan IS NULL AND sakit = 1))
      THEN 1 ELSE 0 END) AS totalSakit,
    SUM(CASE WHEN hadir = 0 AND (ajuan = 'Izin' OR (ajuan IS NULL AND sakit = 0 AND izin = 1))
      THEN 1 ELSE 0 END) AS totalIzin,
    SUM(CASE WHEN hadir = 0 AND ajuan = 'Cuti' THEN 1 ELSE 0 END) AS totalCuti,
    SUM(CASE WHEN hadir = 0 AND ajuan = 'Dinas Luar' THEN 1 ELSE 0 END) AS totalDinas,
    SUM(CASE WHEN hadir = 0 AND ajuan IS NULL AND sakit = 0 AND izin = 0 AND dispen = 1
      THEN 1 ELSE 0 END) AS totalDispen,
    SUM(CASE WHEN hadir = 0 AND ajuan IS NULL AND sakit = 0 AND izin = 0 AND dispen = 0 AND alfa = 1
      THEN 1 ELSE 0 END) AS totalAlfa,
    ROUND(SUM(jam_kerja) / 60.0, 1) AS totalJamKerja,
    ROUND(SUM(lembur) / 60.0, 1) AS totalLembur
  FROM (
    SELECT id_karyawan, tanggal, MAX(nama) AS nama, MAX(COALESCE((SELECT d.nama FROM hr_divisi_nama n JOIN hr_divisi d ON d.id_divisi = n.id_divisi WHERE LOWER(TRIM(n.nama)) = LOWER(TRIM(kelas_divisi)) ORDER BY n.created_at, n.id_nama LIMIT 1), kelas_divisi)) AS divisi,
      MAX(CASE
        WHEN (COALESCE(TRIM(jam_masuk), '') <> ''
              AND COALESCE(status_kehadiran, '') <> 'Alfa')
          OR status_kehadiran IN ('Hadir', 'Terlambat')
        THEN 1 ELSE 0 END) AS hadir,
      MAX(COALESCE(menit_terlambat, 0)) AS telat,
      SUM(COALESCE(menit_terlambat, 0)) AS menit,
      MAX(CASE WHEN status_kehadiran = 'Sakit' THEN 1 ELSE 0 END) AS sakit,
      MAX(CASE WHEN status_kehadiran = 'Izin' THEN 1 ELSE 0 END) AS izin,
      MAX(CASE WHEN status_kehadiran IN ('Dispen', 'Dispensasi')
        THEN 1 ELSE 0 END) AS dispen,
      MAX(CASE WHEN status_kehadiran = 'Alfa' THEN 1 ELSE 0 END) AS alfa,
      MAX((SELECT p.kelompok FROM hr_pengajuan p WHERE p.id_karyawan = absensi_harian.id_karyawan AND absensi_harian.tanggal BETWEEN p.tanggal_mulai AND p.tanggal_selesai AND p.kelompok IN ('Cuti', 'Izin', 'Sakit', 'Dinas Luar') AND "#,
    super::hr_pengajuan::berlaku_sql!(),
    r#" ORDER BY p.tanggal_mulai, p.id_pengajuan LIMIT 1)) AS ajuan,
      SUM(COALESCE(jam_kerja, 0)) AS jam_kerja,
      SUM(COALESCE(lembur, 0)) AS lembur
    FROM absensi_harian
    WHERE bulan = ?1 AND tahun = ?2 AND (?3 = '' OR COALESCE((SELECT d.nama FROM hr_divisi_nama n JOIN hr_divisi d ON d.id_divisi = n.id_divisi WHERE LOWER(TRIM(n.nama)) = LOWER(TRIM(kelas_divisi)) ORDER BY n.created_at, n.id_nama LIMIT 1), kelas_divisi) = ?3)
    GROUP BY id_karyawan, tanggal
  )
  GROUP BY id_karyawan
  ORDER BY nama, id_karyawan;
"#
);

fn rekap_bulanan(
    connection: &rusqlite::Connection,
    bulan: &str,
    tahun: i64,
    divisi: &str,
) -> Result<Value, CommandError> {
    let mut statement = connection
        .prepare(REKAP_BULANAN_SQL)
        .map_err(|_| CommandError::internal())?;
    let rows = statement
        .query_map(params![bulan, tahun, divisi], |row| {
            Ok(json!({
                "idKaryawan": row.get::<_, String>("id_karyawan")?,
                "nama": row.get::<_, Option<String>>("nama")?.unwrap_or_default(),
                "divisi": row.get::<_, Option<String>>("divisi")?.unwrap_or_default(),
                "totalHadir": row.get::<_, i64>("totalHadir")?,
                "totalTerlambat": row.get::<_, i64>("totalTerlambat")?,
                "frekuensiTelat": row.get::<_, i64>("frekuensiTelat")?,
                "totalSakit": row.get::<_, i64>("totalSakit")?,
                "totalIzin": row.get::<_, i64>("totalIzin")?,
                "totalDispen": row.get::<_, i64>("totalDispen")?,
                "totalCuti": row.get::<_, i64>("totalCuti")?,
                "totalDinas": row.get::<_, i64>("totalDinas")?,
                "totalAlfa": row.get::<_, i64>("totalAlfa")?,
                "totalJamKerja": row.get::<_, f64>("totalJamKerja")?,
                "totalLembur": row.get::<_, f64>("totalLembur")?,
            }))
        })
        .map_err(|_| CommandError::internal())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
        .map_err(|_| CommandError::internal())
}

/// Cermin persis `TOP_KARYAWAN_SQL` di `report.ts` (alasannya ditulis di sana).
const TOP_KARYAWAN_SQL: &str = r#"
  SELECT h.id_karyawan, MAX(h.nama) AS nama, MAX(h.divisi) AS divisi,
    COUNT(*) AS total_kehadiran, SUM(h.menit) AS total_telat
  FROM (
    SELECT id_karyawan, tanggal, MAX(nama) AS nama, MAX(COALESCE((SELECT d.nama FROM hr_divisi_nama n JOIN hr_divisi d ON d.id_divisi = n.id_divisi WHERE LOWER(TRIM(n.nama)) = LOWER(TRIM(kelas_divisi)) ORDER BY n.created_at, n.id_nama LIMIT 1), kelas_divisi)) AS divisi,
      MAX(CASE
        WHEN (COALESCE(TRIM(jam_masuk), '') <> ''
              AND COALESCE(status_kehadiran, '') <> 'Alfa')
          OR status_kehadiran IN ('Hadir', 'Terlambat')
        THEN 1 ELSE 0 END) AS hadir,
      SUM(COALESCE(menit_terlambat, 0)) AS menit
    FROM absensi_harian
    WHERE tanggal BETWEEN date('now', '+7 hours', 'start of month')
      AND date('now', '+7 hours')
    GROUP BY id_karyawan, tanggal
  ) h
  JOIN master_data m ON m.id_unik = h.id_karyawan AND m.status_aktif = 'Aktif'
  WHERE h.hadir = 1
  GROUP BY h.id_karyawan
  ORDER BY total_kehadiran DESC, total_telat ASC, nama ASC
  LIMIT ?1;
"#;

fn top_karyawan(connection: &rusqlite::Connection, limit: i64) -> Result<Value, CommandError> {
    let mut statement = connection
        .prepare(TOP_KARYAWAN_SQL)
        .map_err(|_| CommandError::internal())?;
    let rows = statement
        .query_map(params![limit], |row| {
            Ok(json!({
                "id_karyawan": row.get::<_, String>("id_karyawan")?,
                "nama": row.get::<_, Option<String>>("nama")?.unwrap_or_default(),
                "divisi": row.get::<_, Option<String>>("divisi")?.unwrap_or_default(),
                "total_kehadiran": row.get::<_, i64>("total_kehadiran")?,
                "total_telat": row.get::<_, i64>("total_telat")?,
            }))
        })
        .map_err(|_| CommandError::internal())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
        .map_err(|_| CommandError::internal())
}

/// Cermin `MAKS_HARI_LAPORAN` di `validations/laporan-kehadiran.ts`.
pub const MAKS_HARI_LAPORAN: i64 = 92;

/// Cermin `validateRentangLaporan`; pesannya sama kata demi kata.
pub fn validate_rentang_laporan(mulai: &str, selesai: &str) -> Result<(), String> {
    if !super::hari_kerja::tanggal_valid(mulai) || !super::hari_kerja::tanggal_valid(selesai) {
        return Err("Tanggal laporan tidak valid.".to_owned());
    }
    let selisih = super::time_policy::days_between(mulai, selesai)?;
    if selisih < 0 {
        return Err("Tanggal selesai tidak boleh sebelum tanggal mulai.".to_owned());
    }
    if selisih >= MAKS_HARI_LAPORAN {
        return Err(format!(
            "Rentang laporan paling panjang {MAKS_HARI_LAPORAN} hari."
        ));
    }
    Ok(())
}

/// Cermin persis `LAPORAN_KEHADIRAN_SQL` di `src/lib/services/report.ts`
/// (alasannya ditulis di sana), urutan: karyawan, hari, libur, whitelist.
/// Fixture tesnya sama dengan `report.test.ts`.
const LAPORAN_KEHADIRAN_SQL: [(&str, &str); 4] = [
    (
        "karyawan",
        r#"
    SELECT json_object(
      'id', m.id_unik, 'kode', COALESCE(m.kode_karyawan, ''), 'nama', m.nama,
      'divisi', COALESCE(m.divisi, ''),
      'aktif', CASE WHEN m.status_aktif = 'Aktif' THEN 1 ELSE 0 END,
      'hari_kerja', sh.hari_kerja, 'kode_shift', sh.kode_shift)
    FROM master_data m LEFT JOIN tbl_shift sh ON sh.id_shift = m.id_shift
    WHERE m.status_aktif = 'Aktif'
      OR EXISTS (SELECT 1 FROM absensi_harian a WHERE a.id_karyawan = m.id_unik
        AND a.tanggal BETWEEN ?1 AND ?2)
    ORDER BY m.nama;
"#,
    ),
    (
        "hari",
        r#"
    SELECT json_object(
      'id', id_karyawan, 'tanggal', tanggal,
      'hadir', MAX(CASE
        WHEN (COALESCE(TRIM(jam_masuk), '') <> ''
              AND COALESCE(status_kehadiran, '') <> 'Alfa')
          OR status_kehadiran IN ('Hadir', 'Terlambat')
        THEN 1 ELSE 0 END),
      'telat', MAX(COALESCE(menit_terlambat, 0)),
      'menit', SUM(COALESCE(menit_terlambat, 0)),
      'sakit', MAX(CASE WHEN status_kehadiran = 'Sakit' THEN 1 ELSE 0 END),
      'izin', MAX(CASE WHEN status_kehadiran = 'Izin' THEN 1 ELSE 0 END),
      'dispensasi', MAX(CASE WHEN status_kehadiran IN ('Dispen', 'Dispensasi')
        THEN 1 ELSE 0 END),
      'alfa', MAX(CASE WHEN status_kehadiran = 'Alfa' THEN 1 ELSE 0 END))
    FROM absensi_harian
    WHERE tanggal BETWEEN ?1 AND ?2
    GROUP BY id_karyawan, tanggal
    ORDER BY id_karyawan, tanggal;
"#,
    ),
    (
        "libur",
        r#"
    SELECT json_object('tanggal', tanggal, 'nama', nama_libur)
    FROM tbl_hari_libur
    WHERE status_aktif = 1 AND tanggal BETWEEN ?1 AND ?2
    ORDER BY tanggal;
"#,
    ),
    (
        "whitelist",
        r#"
    SELECT json_object('id', id, 'scope_type', scope_type,
      'scope_value', scope_value, 'tanggal_libur', tanggal_libur,
      'keterangan', keterangan, 'status_aktif', status_aktif)
    FROM hari_libur_whitelist
    WHERE status_aktif = 1 AND (COALESCE(TRIM(tanggal_libur), '') = ''
      OR tanggal_libur BETWEEN ?1 AND ?2)
    ORDER BY id;
"#,
    ),
];

/// Data mentah laporan kehadiran; cermin `getLaporanKehadiran`.
fn laporan_kehadiran(
    connection: &rusqlite::Connection,
    mulai: &str,
    selesai: &str,
) -> Result<Value, CommandError> {
    validate_rentang_laporan(mulai, selesai)
        .map_err(|pesan| CommandError::new("OPERATIONAL_VALIDATION_FAILED", pesan))?;
    let hari_ini: String = connection
        .query_row("SELECT date('now', '+7 hours');", [], |row| row.get(0))
        .map_err(|_| CommandError::internal())?;
    let mut hasil = json!({ "mulai": mulai, "selesai": selesai, "hari_ini": hari_ini });
    // Pengajuan cuti/izin/sakit berlaku (v37, A-3), cermin `getLaporanKehadiran`.
    let semua = LAPORAN_KEHADIRAN_SQL
        .into_iter()
        .chain([
            ("pengajuan", super::hr_pengajuan::LAPORAN_PENGAJUAN_SQL),
            ("tukar", super::hr_pengajuan::LAPORAN_TUKAR_SQL),
        ]);
    for (kunci, sql) in semua {
        let mut statement = connection
            .prepare(sql)
            .map_err(|_| CommandError::internal())?;
        let baris = statement
            .query_map(params![mulai, selesai], |row| row.get::<_, String>(0))
            .map_err(|_| CommandError::internal())?
            .map(|teks| teks.map(|teks| serde_json::from_str(&teks).unwrap_or(Value::Null)))
            .collect::<Result<Vec<Value>, _>>()
            .map_err(|_| CommandError::internal())?;
        hasil[kunci] = Value::Array(baris);
    }
    Ok(hasil)
}

pub fn dashboard_data(
    state: &DesktopState,
    kind: &str,
    filter: &Value,
) -> Result<Value, CommandError> {
    let connection = storage::database(&state.data_dir)?;
    if kind == "attendance-report" {
        return laporan_kehadiran(
            &connection,
            text(filter, "tanggal_mulai"),
            text(filter, "tanggal_selesai"),
        );
    }
    if kind == "metrics" {
        return dashboard_metrics(state, &connection);
    }
    if kind == "weekly-trend" {
        return tren_mingguan(&connection);
    }
    // Riwayat tampil dengan nama divisi SEKARANG (HRIS v36, Q-12).
    let kini_log = super::hris::divisi_kini("divisi");
    let kini_harian = super::hris::divisi_kini("a.kelas_divisi");
    // Rentang tanggal filter; satu tanggal = rentang satu hari, sehingga kedua
    // kueri di bawah selalu memakai `BETWEEN ?1 AND ?2`.
    let rentang_tanggal = || -> Result<(String, String), CommandError> {
        let mulai = text(filter, "tanggal_mulai");
        let selesai = text(filter, "tanggal_selesai");
        if !mulai.is_empty() && !selesai.is_empty() {
            return Ok((mulai.to_owned(), selesai.to_owned()));
        }
        let tanggal = if text(filter, "tanggal").is_empty() {
            connection
                .query_row("SELECT date('now','+7 hours');", [], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|_| CommandError::internal())?
        } else {
            text(filter, "tanggal").to_owned()
        };
        Ok((tanggal.clone(), tanggal))
    };
    if kind == "scan-history" {
        let (mulai, selesai) = rentang_tanggal()?;
        let search = text(filter, "search");
        let limit = filter
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(200)
            .clamp(1, 500);
        let offset = filter
            .get("offset")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        return rows_as_json_dengan(
            &connection,
            &format!(
                r#"
          SELECT json_object(
            'id_log', id_log,
            'timestamp_scan', timestamp_scan,
            'tanggal_kerja', tanggal_kerja,
            'jam_scan', jam_scan,
            'id_karyawan', id_karyawan,
            'nama', nama,
            'divisi', {kini_log},
            'jenis_scan', jenis_scan,
            'status_proses', status_proses,
            'sumber_data', sumber_data,
            'catatan_sistem', COALESCE(catatan_sistem,''),
            'keterangan', COALESCE(keterangan,''),
            'menit_terlambat', COALESCE(menit_terlambat, 0),
            'menit_datang_awal', COALESCE(menit_datang_awal, 0),
            'id_referensi', COALESCE(id_referensi,''),
            'kode_operator', COALESCE(kode_operator,'')
          )
          FROM log_scan WHERE tanggal_kerja BETWEEN ?1 AND ?2
            AND (?3 = '' OR nama LIKE '%' || ?3 || '%' OR id_karyawan LIKE '%' || ?3 || '%'
              OR divisi LIKE '%' || ?3 || '%' OR id_referensi LIKE '%' || ?3 || '%' OR kode_operator LIKE '%' || ?3 || '%')
          ORDER BY timestamp_scan DESC, id_log DESC LIMIT {limit} OFFSET {offset};
        "#
            ),
            params![mulai, selesai, search],
        );
    }
    if kind == "daily" {
        let (mulai, selesai) = rentang_tanggal()?;
        return rows_as_json_dengan(
            &connection,
            &format!(
                r#"
          SELECT json_object(
            'id_absensi', a.id_absensi,
            'tanggal', a.tanggal,
            'id_karyawan', a.id_karyawan,
            'nama', a.nama,
            'kelas_divisi', {kini_harian},
            'jam_masuk', COALESCE(a.jam_masuk,''),
            'jam_pulang', COALESCE(a.jam_pulang,''),
            'status_kehadiran', a.status_kehadiran,
            'status_absen', a.status_absen,
            'keterangan', COALESCE(a.keterangan,''),
            'sumber', a.sumber,
            'update_terakhir', COALESCE(a.update_terakhir,''),
            'menit_terlambat', a.menit_terlambat,
            'menit_datang_awal', COALESCE(a.menit_datang_awal, 0),
            'jam_kerja', a.jam_kerja,
            'lembur', a.lembur,
            'jam_kerja_kurang', COALESCE(a.jam_kerja_kurang, 0),
            'id_shift', a.id_shift,
            'bulan', COALESCE(a.bulan,''),
            'tahun', a.tahun,
            'id_sesi', COALESCE(a.id_sesi,''),
            'mode_tugas', COALESCE(a.mode_tugas,'NORMAL'),
            'id_backup', COALESCE(a.id_backup,''),
            'id_karyawan_asal', COALESCE(a.id_karyawan_asal,''),
            'tanggal_tugas', COALESCE(a.tanggal_tugas,''),
            'kode_karyawan', COALESCE(m.kode_karyawan,''),
            'nama_shift', COALESCE(s.nama_shift,''),
            'kode_shift', COALESCE(s.kode_shift, a.id_shift)
          )
          FROM absensi_harian a LEFT JOIN master_data m ON a.id_karyawan = m.id_unik
          LEFT JOIN tbl_shift s ON a.id_shift = s.id_shift WHERE a.tanggal BETWEEN ?1 AND ?2
          AND (?3 = '' OR {kini_harian} = ?3) ORDER BY a.update_terakhir DESC, a.tanggal DESC, a.nama;
        "#
            ),
            params![mulai, selesai, text(filter, "divisi")],
        );
    }

    if kind == "monthly" {
        let month = text(filter, "bulan").to_owned();
        let year = filter
            .get("tahun")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| {
                connection
                    .query_row(
                        "SELECT CAST(strftime('%Y','now','+7 hours') AS INTEGER);",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap_or_default()
            });
        let month = if month.is_empty() {
            let bulan_ke: i64 = connection
                .query_row(
                    "SELECT CAST(strftime('%m','now','+7 hours') AS INTEGER);",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| CommandError::internal())?;
            [
                "Januari", "Februari", "Maret", "April", "Mei", "Juni", "Juli", "Agustus",
                "September", "Oktober", "November", "Desember",
            ][(bulan_ke.clamp(1, 12) - 1) as usize]
                .to_owned()
        } else {
            month
        };
        return rekap_bulanan(&connection, &month, year, text(filter, "divisi"));
    }
    if kind == "top" {
        let limit = filter
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(5)
            .clamp(1, 50);
        return top_karyawan(&connection, limit);
    }
    Err(CommandError::new(
        "OPERATIONAL_VALIDATION_FAILED",
        "Jenis data dashboard tidak dikenali.",
    ))
}

/// Kembar `selaraskanAbsensiSetelahHapus` di `history-mutation.ts`.
///
/// Hanya sesi bersumber `sources` pada tanggal itu yang disentuh; versi
/// sebelumnya ikut menghapus absensi H-1 walau H-1 punya scan sendiri, dan
/// hanya satu dari dua baris terhapus itu yang masuk outbox. Setiap perubahan
/// di sini masuk outbox di transaksi yang sama (aturan 3).
fn selaraskan_absensi_setelah_hapus(
    transaction: &Transaction<'_>,
    client_id: &str,
    id_karyawan: &str,
    tanggal: &str,
    sources: &[&str],
    now: &str,
) -> Result<(), CommandError> {
    let placeholders = vec!["?"; sources.len()].join(", ");
    let mut args: Vec<&str> = vec![id_karyawan, tanggal];
    args.extend_from_slice(sources);
    let session: Option<(String, i64)> = transaction
        .query_row(
            &format!(
                "SELECT id_sesi, id_shift FROM absensi_harian WHERE id_karyawan = ? AND tanggal = ? AND sumber IN ({placeholders}) ORDER BY update_terakhir DESC LIMIT 1;"
            ),
            rusqlite::params_from_iter(args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;
    let Some((id_sesi, id_shift)) = session else {
        return Ok(());
    };
    let current_revision = revision(transaction, "attendance", &id_sesi);

    let logs: Vec<(String, String, String)> = {
        let mut statement = transaction
            .prepare("SELECT jenis_scan, jam_scan, sumber_data FROM log_scan WHERE id_karyawan = ? AND tanggal_kerja = ? ORDER BY jam_scan ASC;")
            .map_err(|_| CommandError::internal())?;
        let rows = statement
            .query_map(params![id_karyawan, tanggal], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|_| CommandError::internal())?;
        rows.collect::<Result<_, _>>()
            .map_err(|_| CommandError::internal())?
    };

    if logs.is_empty() {
        transaction
            .execute(
                "DELETE FROM absensi_harian WHERE id_sesi = ?;",
                params![id_sesi],
            )
            .map_err(|_| CommandError::internal())?;
        sync::enqueue(
            transaction,
            client_id,
            "attendance",
            "delete",
            &id_sesi,
            &json!({ "id_sesi": id_sesi }),
            current_revision,
        )?;
        return Ok(());
    }

    let in_log = logs.iter().find(|log| log.0 == "Masuk");
    let out_log = logs.iter().rev().find(|log| log.0 == "Pulang");
    let tidak_hadir = logs
        .iter()
        .find(|log| matches!(log.0.as_str(), "Sakit" | "Izin" | "Dispen" | "Alfa"));
    let sumber = logs[0].2.as_str();

    if let (None, None, Some(status)) = (in_log, out_log, tidak_hadir) {
        // Yang tersisa koreksi Sakit/Izin/Dispen/Alfa: kembalikan status itu.
        transaction
            .execute(
                "UPDATE absensi_harian SET jam_masuk = '', jam_pulang = '', status_kehadiran = ?, status_absen = 'Tidak Hadir', sumber = ?, update_terakhir = ?, menit_terlambat = 0, menit_datang_awal = 0, jam_kerja = 0, lembur = 0, jam_kerja_kurang = 0 WHERE id_sesi = ?;",
                params![status.0, sumber, now, id_sesi],
            )
            .map_err(|_| CommandError::internal())?;
    } else {
        let in_val = in_log
            .map(|log| format_date_time_str(tanggal, &log.1))
            .unwrap_or_default();
        let in_m = parse_time_min(&in_val);
        let out_m = out_log.and_then(|log| parse_time_min(&log.1));
        // Pulang lebih awal dari masuk berarti shift lintas hari.
        let out_date: String = match (in_m, out_m) {
            (Some(masuk), Some(pulang)) if pulang < masuk => transaction
                .query_row("SELECT date(?, '+1 day');", [tanggal], |r| r.get(0))
                .map_err(|_| CommandError::internal())?,
            _ => tanggal.to_owned(),
        };
        let out_val = out_log
            .map(|log| format_date_time_str(&out_date, &log.1))
            .unwrap_or_default();
        let recalc = recalc_with_shift_rules(
            &load_shift_clock_rules(transaction, id_shift),
            in_m,
            clock_duration(in_m, out_m),
        );
        let status_absen = if !in_val.is_empty() && !out_val.is_empty() {
            "Lengkap"
        } else if !in_val.is_empty() {
            "Belum Pulang"
        } else {
            "Perlu Verifikasi"
        };
        transaction
            .execute(
                "UPDATE absensi_harian SET jam_masuk = ?, jam_pulang = ?, status_kehadiran = 'Hadir', status_absen = ?, sumber = ?, update_terakhir = ?, menit_terlambat = ?, menit_datang_awal = ?, jam_kerja = ?, lembur = ?, jam_kerja_kurang = ? WHERE id_sesi = ?;",
                params![
                    in_val,
                    out_val,
                    status_absen,
                    sumber,
                    now,
                    recalc.late_minutes,
                    recalc.early_minutes,
                    recalc.work_minutes,
                    recalc.overtime_minutes,
                    recalc.shortage_minutes,
                    id_sesi
                ],
            )
            .map_err(|_| CommandError::internal())?;
    }
    let attendance = attendance_json(transaction, &id_sesi)?;
    sync::enqueue(
        transaction,
        client_id,
        "attendance",
        "update",
        &id_sesi,
        &attendance,
        current_revision,
    )?;
    Ok(())
}

pub fn delete_correction(
    state: &DesktopState,
    id_referensi: &str,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    let row: Option<(String, String, String, String)> = transaction
        .query_row(
            "SELECT id_karyawan, tanggal, nama, COALESCE(timestamp, '') FROM koreksi_admin WHERE id_referensi = ? LIMIT 1;",
            params![id_referensi],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let Some((id_karyawan, tanggal, nama, stempel)) = row else {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Data koreksi admin tidak ditemukan.",
        ));
    };

    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "DELETE FROM koreksi_admin WHERE id_referensi = ?;",
            params![id_referensi],
        )
        .map_err(|_| CommandError::internal())?;

    // Pada mode pengganti id_referensi log berisi ID backup (dibaca scanner
    // sebagai identitas sesi), jadi lognya dikenali dari stempel waktu yang
    // ditulis bersamaan dengan baris koreksinya. Kembar dengan handler cloud.
    transaction
        .execute(
            "DELETE FROM log_scan WHERE id_referensi = ?1 OR (?2 <> '' AND sumber_data = 'Koreksi Admin' AND id_karyawan = ?3 AND tanggal_kerja = ?4 AND timestamp_scan = ?2 AND COALESCE(id_referensi, '') NOT LIKE 'KOR-%');",
            params![id_referensi, stempel, id_karyawan, tanggal],
        )
        .map_err(|_| CommandError::internal())?;

    selaraskan_absensi_setelah_hapus(
        &transaction,
        &client_id,
        &id_karyawan,
        &tanggal,
        &["Koreksi Admin"],
        &now,
    )?;

    transaction
        .execute(
            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Koreksi', ?, ?, ?, ?, ?, 'Berhasil');",
            params![now, tanggal, id_karyawan, nama, id_referensi, format!("Koreksi dihapus oleh Operator {operator}.")],
        )
        .map_err(|_| CommandError::internal())?;

    let current_revision = revision(&transaction, "correction", id_referensi);
    sync::enqueue(
        &transaction,
        &client_id,
        "correction",
        "delete",
        id_referensi,
        &json!({ "id_referensi": id_referensi, "id_karyawan": id_karyawan, "tanggal": tanggal, "timestamp": stempel }),
        current_revision,
    )?;

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(
        json!({ "sukses": true, "pesan": format!("Koreksi admin '{id_referensi}' berhasil dihapus.") }),
    )
}

pub fn update_attendance(
    state: &DesktopState,
    id_sesi: &str,
    patch: &Value,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    let current: Option<(
        String,
        String,
        String,
        i64,
        String,
        String,
        String,
        String,
        String,
    )> = transaction
        .query_row(
            "SELECT id_karyawan, tanggal, nama, id_shift, COALESCE(jam_masuk, ''), COALESCE(jam_pulang, ''), COALESCE(status_kehadiran, 'Hadir'), COALESCE(status_absen, ''), COALESCE(keterangan, '') FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
            params![id_sesi],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let Some((
        id_karyawan,
        tanggal,
        nama,
        id_shift,
        cur_masuk,
        cur_pulang,
        cur_status,
        _cur_absen,
        cur_ket,
    )) = current
    else {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Data absensi harian tidak ditemukan.",
        ));
    };

    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    let next_date: String = transaction
        .query_row("SELECT date(?, '+1 day');", params![&tanggal], |r| r.get(0))
        .unwrap_or_else(|_| tanggal.clone());

    let shift_rules = load_shift_clock_rules(&transaction, id_shift);
    let shift_in_min = parse_time_min(&shift_rules.0).unwrap_or(420);
    let shift_out_min = parse_time_min(&shift_rules.1).unwrap_or(900);
    let is_overnight = shift_out_min < shift_in_min;

    let patch_masuk = text(patch, "jam_masuk");
    let patch_pulang = text(patch, "jam_pulang");
    let patch_status = text(patch, "status_kehadiran");
    let patch_absen = text(patch, "status_absen");
    let patch_ket = text(patch, "keterangan");

    let status_kehadiran = if !patch_status.is_empty() {
        patch_status.to_owned()
    } else {
        cur_status
    };
    let keterangan = if !patch_ket.is_empty() {
        patch_ket.to_owned()
    } else {
        cur_ket
    };

    let mut check_in_val = if patch.get("jam_masuk").is_some() {
        if patch_masuk.is_empty() {
            String::new()
        } else {
            format_date_time_str(&tanggal, patch_masuk)
        }
    } else if !cur_masuk.is_empty() {
        format_date_time_str(&tanggal, &cur_masuk)
    } else {
        String::new()
    };

    let in_min = parse_time_min(&check_in_val);

    let mut check_out_val = if patch.get("jam_pulang").is_some() {
        if patch_pulang.is_empty() {
            String::new()
        } else {
            let out_min = parse_time_min(patch_pulang).unwrap_or(0);
            let is_cross = match in_min {
                Some(in_m) => out_min < in_m,
                None => is_overnight && out_min < shift_in_min,
            };
            let target_out_date = if is_cross { &next_date } else { &tanggal };
            format_date_time_str(target_out_date, patch_pulang)
        }
    } else if !cur_pulang.is_empty() {
        let out_min = parse_time_min(&cur_pulang).unwrap_or(0);
        let is_cross = match in_min {
            Some(in_m) => out_min < in_m,
            None => is_overnight && out_min < shift_in_min,
        };
        let target_out_date = if is_cross { &next_date } else { &tanggal };
        format_date_time_str(target_out_date, &cur_pulang)
    } else {
        String::new()
    };

    let mut calculated_late = 0_i64;
    let mut calculated_early = 0_i64;
    let mut calculated_work = 0_i64;
    let mut calculated_overtime = 0_i64;
    let mut calculated_shortage = 0_i64;

    if matches!(
        status_kehadiran.as_str(),
        "Sakit" | "Izin" | "Dispen" | "Alfa"
    ) {
        check_in_val = String::new();
        check_out_val = String::new();
    } else {
        let in_m = parse_time_min(&check_in_val);
        let out_m = parse_time_min(&check_out_val);

        let mut duration = clock_duration(in_m, out_m);
        if let Some(value) = duration.as_mut() {
            if check_out_val.starts_with(&next_date)
                && check_in_val.starts_with(&tanggal)
                && next_date != tanggal
                && out_m >= in_m
            {
                *value += 1440;
            }
        }
        let recalc = recalc_with_shift_rules(&shift_rules, in_m, duration);
        calculated_late = recalc.late_minutes;
        calculated_early = recalc.early_minutes;
        calculated_work = recalc.work_minutes;
        calculated_overtime = recalc.overtime_minutes;
        calculated_shortage = recalc.shortage_minutes;
    }

    let status_absen = if !patch_absen.is_empty() {
        patch_absen.to_owned()
    } else if matches!(
        status_kehadiran.as_str(),
        "Sakit" | "Izin" | "Dispen" | "Alfa"
    ) {
        "Tidak Hadir".to_owned()
    } else if !check_in_val.is_empty() && !check_out_val.is_empty() {
        "Lengkap".to_owned()
    } else if !check_in_val.is_empty() {
        "Belum Pulang".to_owned()
    } else {
        "Perlu Verifikasi".to_owned()
    };

    transaction
        .execute(
            r#"
            UPDATE absensi_harian SET
              jam_masuk = ?,
              jam_pulang = ?,
              status_kehadiran = ?,
              status_absen = ?,
              keterangan = ?,
              update_terakhir = ?,
              menit_terlambat = ?,
              menit_datang_awal = ?,
              jam_kerja = ?,
              lembur = ?,
              jam_kerja_kurang = ?
            WHERE id_sesi = ?;
            "#,
            params![
                check_in_val,
                check_out_val,
                status_kehadiran,
                status_absen,
                keterangan,
                now,
                calculated_late,
                calculated_early,
                calculated_work,
                calculated_overtime,
                calculated_shortage,
                id_sesi
            ],
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Edit Absensi', ?, ?, ?, ?, ?, 'Berhasil');",
            params![now, tanggal, id_karyawan, nama, id_sesi, format!("Diedit oleh Operator {operator}. Jam Masuk: '{check_in_val}', Jam Pulang: '{check_out_val}', Status: '{status_kehadiran}/{status_absen}'.")],
        )
        .map_err(|_| CommandError::internal())?;

    let current_revision = revision(&transaction, "attendance", id_sesi);
    let att_payload = attendance_json(&transaction, id_sesi).unwrap_or_else(|_| {
        json!({
            "id_sesi": id_sesi,
            "jam_masuk": check_in_val,
            "jam_pulang": check_out_val,
            "status_kehadiran": status_kehadiran,
            "status_absen": status_absen,
            "keterangan": keterangan,
        })
    });
    sync::enqueue(
        &transaction,
        &client_id,
        "attendance",
        "update",
        id_sesi,
        &att_payload,
        current_revision,
    )?;

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": "Data absensi harian berhasil diperbarui." }))
}

pub fn delete_attendance(
    state: &DesktopState,
    id_sesi: &str,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    let current: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT id_karyawan, tanggal, nama FROM absensi_harian WHERE id_sesi = ? LIMIT 1;",
            params![id_sesi],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let Some((id_karyawan, tanggal, nama)) = current else {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Data absensi harian tidak ditemukan.",
        ));
    };

    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "DELETE FROM absensi_harian WHERE id_sesi = ?;",
            params![id_sesi],
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Absensi', ?, ?, ?, ?, ?, 'Berhasil');",
            params![now, tanggal, id_karyawan, nama, id_sesi, format!("Dihapus oleh Operator {operator}.")],
        )
        .map_err(|_| CommandError::internal())?;

    let current_revision = revision(&transaction, "attendance", id_sesi);
    sync::enqueue(
        &transaction,
        &client_id,
        "attendance",
        "delete",
        id_sesi,
        &json!({ "id_sesi": id_sesi }),
        current_revision,
    )?;

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": "Data absensi harian berhasil dihapus." }))
}

pub fn delete_log_scan(
    state: &DesktopState,
    id_log: i64,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    let current: Option<(String, String, String, String, String)> = transaction
        .query_row(
            "SELECT id_karyawan, tanggal_kerja, nama, jenis_scan, COALESCE(id_referensi, '') FROM log_scan WHERE id_log = ? LIMIT 1;",
            params![id_log],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let Some((id_karyawan, tanggal, nama, jenis_scan_deleted, referensi)) = current else {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Log scan tidak ditemukan.",
        ));
    };

    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute("DELETE FROM log_scan WHERE id_log = ?;", params![id_log])
        .map_err(|_| CommandError::internal())?;

    let remaining_count: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM log_scan WHERE id_karyawan = ? AND tanggal_kerja = ?;",
            params![id_karyawan, tanggal],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    let abs_row: Option<(String, i64, Option<String>, Option<String>, i64, i64)> = transaction
        .query_row(
            "SELECT id_sesi, id_shift, jam_masuk, jam_pulang, menit_terlambat, menit_datang_awal FROM absensi_harian WHERE id_karyawan = ? AND (tanggal = ? OR tanggal = date(?, '-1 day')) ORDER BY (CASE WHEN tanggal = ? THEN 0 ELSE 1 END) ASC LIMIT 1;",
            params![id_karyawan, tanggal, tanggal, tanggal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    if let Some((id_sesi, id_shift, existing_in, existing_out, existing_late, existing_early)) =
        abs_row
    {
        if remaining_count == 0 {
            transaction
                .execute(
                    "DELETE FROM absensi_harian WHERE id_karyawan = ? AND (tanggal = ? OR tanggal = date(?, '-1 day'));",
                    params![id_karyawan, tanggal, tanggal],
                )
                .map_err(|_| CommandError::internal())?;
            let att_rev = revision(&transaction, "attendance", &id_sesi);
            let _ = sync::enqueue(
                &transaction,
                &client_id,
                "attendance",
                "delete",
                &id_sesi,
                &json!({ "id_sesi": id_sesi }),
                att_rev,
            );
        } else {
            let in_log: Option<String> = transaction
                .query_row(
                    "SELECT jam_scan FROM log_scan WHERE id_karyawan = ? AND tanggal_kerja = ? AND jenis_scan = 'Masuk' ORDER BY jam_scan ASC LIMIT 1;",
                    params![id_karyawan, tanggal],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None);
            let out_log: Option<String> = transaction
                .query_row(
                    "SELECT jam_scan FROM log_scan WHERE id_karyawan = ? AND tanggal_kerja = ? AND jenis_scan = 'Pulang' ORDER BY jam_scan DESC LIMIT 1;",
                    params![id_karyawan, tanggal],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None);

            let in_val = if jenis_scan_deleted == "Masuk" {
                in_log
                    .map(|t| format_date_time_str(&tanggal, &t))
                    .unwrap_or_default()
            } else {
                in_log
                    .map(|t| format_date_time_str(&tanggal, &t))
                    .unwrap_or_else(|| existing_in.unwrap_or_default())
            };

            let out_val = if jenis_scan_deleted == "Pulang" {
                out_log
                    .map(|t| format_date_time_str(&tanggal, &t))
                    .unwrap_or_default()
            } else {
                out_log
                    .map(|t| format_date_time_str(&tanggal, &t))
                    .unwrap_or_else(|| existing_out.unwrap_or_default())
            };

            if in_val.is_empty() && out_val.is_empty() {
                transaction
                    .execute(
                        "DELETE FROM absensi_harian WHERE id_sesi = ?;",
                        params![id_sesi],
                    )
                    .map_err(|_| CommandError::internal())?;
                let att_rev = revision(&transaction, "attendance", &id_sesi);
                let _ = sync::enqueue(
                    &transaction,
                    &client_id,
                    "attendance",
                    "delete",
                    &id_sesi,
                    &json!({ "id_sesi": id_sesi }),
                    att_rev,
                );
            } else {
                let in_m = parse_time_min(&in_val);
                let recalc = recalc_with_shift_rules(
                    &load_shift_clock_rules(&transaction, id_shift),
                    in_m,
                    clock_duration(in_m, parse_time_min(&out_val)),
                );
                // Log Pulang yang dihapus tidak mengubah kapan karyawannya masuk,
                // jadi terlambat/datang awal yang sudah tercatat dipertahankan.
                let keep_entry = jenis_scan_deleted == "Pulang" && !in_val.is_empty();
                let calculated_late = if keep_entry {
                    existing_late
                } else {
                    recalc.late_minutes
                };
                let calculated_early = if keep_entry {
                    existing_early
                } else {
                    recalc.early_minutes
                };
                let calculated_work = recalc.work_minutes;
                let calculated_overtime = recalc.overtime_minutes;
                let calculated_shortage = recalc.shortage_minutes;

                let status_absen = if !in_val.is_empty() && !out_val.is_empty() {
                    "Lengkap"
                } else if !in_val.is_empty() {
                    "Belum Pulang"
                } else {
                    "Perlu Verifikasi"
                };

                let _ = transaction.execute(
                    "UPDATE absensi_harian SET jam_masuk = ?, jam_pulang = ?, status_absen = ?, update_terakhir = ?, menit_terlambat = ?, menit_datang_awal = ?, jam_kerja = ?, lembur = ?, jam_kerja_kurang = ? WHERE id_sesi = ?;",
                    params![
                        in_val,
                        out_val,
                        status_absen,
                        now,
                        calculated_late,
                        calculated_early,
                        calculated_work,
                        calculated_overtime,
                        calculated_shortage,
                        id_sesi
                    ],
                );

                if let Ok(att_val) = attendance_json(&transaction, &id_sesi) {
                    let att_rev = revision(&transaction, "attendance", &id_sesi);
                    let _ = sync::enqueue(
                        &transaction,
                        &client_id,
                        "attendance",
                        "update",
                        &id_sesi,
                        &att_val,
                        att_rev,
                    );
                }
            }
        }
    }

    // Riwayat asal ikut terhapus begitu tidak ada lagi log yang merujuknya.
    // Selama masih ada log lain dengan referensi sama — misalnya satu import
    // yang membuat baris Masuk DAN Pulang — riwayatnya dipertahankan supaya
    // log yang tersisa tidak menggantung tanpa asal-usul.
    //
    // Prefiks id_referensi membedakan sumbernya: `KOR-` koreksi admin,
    // `IMP-` import manual. ID penugasan backup tidak berawalan keduanya,
    // jadi penugasan backup tidak pernah ikut terhapus.
    if !referensi.is_empty() {
        let masih_dirujuk: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM log_scan WHERE COALESCE(id_referensi, '') = ?;",
                params![&referensi],
                |r| r.get(0),
            )
            .unwrap_or(0);

        if masih_dirujuk == 0 {
            if referensi.starts_with("KOR-") {
                let terhapus = transaction
                    .execute(
                        "DELETE FROM koreksi_admin WHERE id_referensi = ?;",
                        params![&referensi],
                    )
                    .unwrap_or(0);
                if terhapus > 0 {
                    let rev = revision(&transaction, "correction", &referensi);
                    sync::enqueue(
                        &transaction,
                        &client_id,
                        "correction",
                        "delete",
                        &referensi,
                        &json!({ "id_referensi": &referensi }),
                        rev,
                    )?;
                    transaction
                        .execute(
                            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Koreksi Admin', ?, ?, ?, ?, ?, 'Berhasil');",
                            params![now, tanggal, id_karyawan, nama, &referensi, format!("Ikut terhapus bersama log scan terakhir yang merujuknya (Operator {operator}).")],
                        )
                        .map_err(|_| CommandError::internal())?;
                }
            } else if referensi.starts_with("IMP-") {
                let terhapus = transaction
                    .execute(
                        "DELETE FROM import_offline WHERE event_key = ?;",
                        params![&referensi],
                    )
                    .unwrap_or(0);
                if terhapus > 0 {
                    let rev = revision(&transaction, "offline-import", &referensi);
                    sync::enqueue(
                        &transaction,
                        &client_id,
                        "offline-import",
                        "delete",
                        &referensi,
                        &json!({ "event_key": &referensi }),
                        rev,
                    )?;
                    transaction
                        .execute(
                            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Import Manual', ?, ?, ?, ?, ?, 'Berhasil');",
                            params![now, tanggal, id_karyawan, nama, &referensi, format!("Ikut terhapus bersama log scan terakhir yang merujuknya (Operator {operator}).")],
                        )
                        .map_err(|_| CommandError::internal())?;
                }
            }
        }
    }

    transaction
        .execute(
            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Log Scan', ?, ?, ?, ?, ?, 'Berhasil');",
            params![now, tanggal, id_karyawan, nama, id_log.to_string(), format!("Dihapus oleh Operator {operator}.")],
        )
        .map_err(|_| CommandError::internal())?;

    let current_revision = revision(&transaction, "log-scan", &id_log.to_string());
    sync::enqueue(
        &transaction,
        &client_id,
        "log-scan",
        "delete",
        &id_log.to_string(),
        &json!({ "id_log": id_log }),
        current_revision,
    )?;

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": "Log scan berhasil dihapus." }))
}

pub fn delete_import_offline(
    state: &DesktopState,
    event_key: &str,
    operator: &str,
) -> Result<Value, CommandError> {
    let client_id = sync::ensure_client_id(state)?;
    let mut connection = storage::database(&state.data_dir)?;
    let transaction = connection
        .transaction()
        .map_err(|_| CommandError::internal())?;

    let current: Option<(String, String, String, String, String)> = transaction
        .query_row(
            "SELECT id_unik, tanggal, COALESCE(nama, ''), COALESCE(timestamp_input, ''), COALESCE(status_proses, '') FROM import_offline WHERE event_key = ? LIMIT 1;",
            params![event_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|_| CommandError::internal())?;

    let Some((id_unik, tanggal, nama, stempel, status_proses)) = current else {
        return Err(CommandError::new(
            "OPERATIONAL_NOT_FOUND",
            "Data import offline tidak ditemukan.",
        ));
    };

    let now: String = transaction
        .query_row(
            "SELECT strftime('%Y-%m-%d %H:%M:%S','now','+7 hours');",
            [],
            |r| r.get(0),
        )
        .map_err(|_| CommandError::internal())?;

    transaction
        .execute(
            "DELETE FROM import_offline WHERE event_key = ?;",
            params![event_key],
        )
        .map_err(|_| CommandError::internal())?;

    // Baris Gagal (ditulis jalur Web) tidak pernah menulis absensi maupun log.
    if status_proses != "Gagal" {
        // Log milik import INI saja: lewat event_key, atau — pada mode
        // pengganti, yang id_referensi-nya berisi ID backup — lewat stempel
        // waktu yang sama dengan baris importnya. Log tanpa referensi adalah
        // data lama. Kembar dengan `hapusImportOffline` dan handler cloud.
        transaction
            .execute(
                "DELETE FROM log_scan WHERE id_referensi = ?1 OR (sumber_data IN ('Import Offline', 'Import Manual') AND id_karyawan = ?2 AND tanggal_kerja = ?3 AND ((?4 <> '' AND timestamp_scan = ?4 AND COALESCE(id_referensi, '') NOT LIKE 'IMP-%') OR COALESCE(id_referensi, '') = ''));",
                params![event_key, id_unik, tanggal, stempel],
            )
            .map_err(|_| CommandError::internal())?;
        selaraskan_absensi_setelah_hapus(
            &transaction,
            &client_id,
            &id_unik,
            &tanggal,
            &["Import Manual", "Import Offline"],
            &now,
        )?;
    }

    transaction
        .execute(
            "INSERT INTO audit_absensi (waktu, jenis, tanggal, id_karyawan, nama, baris_referensi, detail, status) VALUES (?, 'Hapus Import Offline', ?, ?, ?, ?, ?, 'Berhasil');",
            params![now, tanggal, id_unik, nama, event_key, format!("Dihapus oleh Operator {operator}.")],
        )
        .map_err(|_| CommandError::internal())?;

    let current_revision = revision(&transaction, "offline-import", event_key);
    sync::enqueue(
        &transaction,
        &client_id,
        "offline-import",
        "delete",
        event_key,
        &json!({ "event_key": event_key, "id_unik": id_unik, "tanggal": tanggal, "timestamp_input": stempel }),
        current_revision,
    )?;

    transaction.commit().map_err(|_| CommandError::internal())?;
    Ok(json!({ "sukses": true, "pesan": "Data import offline berhasil dihapus." }))
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, RwLock};

    use reqwest::Client;
    use serde_json::{json, Value};
    use tempfile::tempdir;

    use super::{
        create_backup, create_correction, dashboard_data, delete_correction, delete_import_offline,
        import_offline, is_clock, laporan_kehadiran, read_explicit_shift, rekap_bulanan,
        rekap_per_tanggal, storage, top_karyawan, validate_rentang_laporan, DesktopState,
    };

    /// Vektor yang sama dengan `waktu-import.test.ts`.
    #[test]
    fn waktu_import_vektor_kembar() {
        const HARI_INI: &str = "2026-10-23";
        const JAM_SEKARANG: &str = "06:30";
        let periksa = |tanggal: &str, masuk: &str| {
            super::periksa_waktu_import(tanggal, masuk, HARI_INI, JAM_SEKARANG)
        };
        assert_eq!(periksa("2026-10-20", "22:00"), None);
        assert_eq!(
            periksa("2026-10-24", "07:00").as_deref(),
            Some("Tanggal 2026-10-24 belum terjadi; absensi berjam hanya boleh untuk hari ini atau sebelumnya.")
        );
        assert_eq!(
            periksa(HARI_INI, "22:00").as_deref(),
            Some("Jam masuk 22:00 pada 2026-10-23 belum terjadi. Untuk shift malam, isi tanggal hari shift dimulai.")
        );
        assert_eq!(periksa(HARI_INI, "06:30:00"), None);
        assert_eq!(periksa(HARI_INI, ""), None);
    }

    #[test]
    fn jam_dan_shift_eksplisit_divalidasi_presisi() {
        assert!(is_clock("07:05", false));
        assert!(is_clock("23:59:59", true));
        assert!(!is_clock("23:59:59", false));
        assert!(!is_clock("ab:cd", false));
        assert!(!is_clock("24:00", false));
        assert!(!is_clock("7:05", false));
        // Formulir mengirim angka; string lama tetap diterima.
        assert_eq!(read_explicit_shift(&json!({"id_shift": 2})), Some(2));
        assert_eq!(read_explicit_shift(&json!({"id_shift": "3"})), Some(3));
        assert_eq!(read_explicit_shift(&json!({"id_shift": 0})), None);
        assert_eq!(read_explicit_shift(&json!({})), None);
    }

    #[test]
    fn hapus_koreksi_tidak_menyentuh_hari_lain_dan_masuk_outbox() {
        let (_directory, state) = fixture();
        // Fixture: K001 punya absensi Scanner 2026-08-12. Koreksi Sakit H+1.
        let koreksi = create_correction(
            &state,
            &json!({"tanggal": "2026-08-13", "id_karyawan": "K001", "jenis_koreksi": "Sakit"}),
            "SPD001",
        )
        .expect("koreksi");
        let reference = koreksi["id_referensi"]
            .as_str()
            .expect("referensi")
            .to_owned();
        delete_correction(&state, &reference, "SPD001").expect("hapus koreksi");

        let connection = storage::database(&state.data_dir).expect("db");
        let hitung = |sql: &str| -> i64 {
            connection
                .query_row(sql, [], |row| row.get(0))
                .expect("hitung")
        };
        assert_eq!(
            hitung("SELECT COUNT(*) FROM absensi_harian WHERE id_karyawan = 'K001' AND tanggal = '2026-08-12';"),
            1,
            "absensi H-1 yang punya scan sendiri wajib utuh"
        );
        assert_eq!(
            hitung("SELECT COUNT(*) FROM absensi_harian WHERE id_karyawan = 'K001' AND tanggal = '2026-08-13';"),
            0
        );
        assert_eq!(
            hitung("SELECT COUNT(*) FROM desktop_sync_outbox WHERE domain = 'attendance' AND operation = 'delete';"),
            1,
            "penghapusan absensi wajib masuk outbox"
        );
    }

    #[test]
    fn hapus_koreksi_mode_pengganti_membatalkan_efeknya() {
        let (_directory, state) = fixture();
        create_backup(
            &state,
            &json!({"tanggal_tugas": "2026-08-15", "id_karyawan_asal": "K001",
                "id_karyawan_pengganti": "K002", "id_shift_backup": 2}),
            "SPD001",
        )
        .expect("backup");
        let koreksi = create_correction(
            &state,
            &json!({"tanggal": "2026-08-15", "id_karyawan": "K002",
                "jenis_koreksi": "Terlambat", "jam_koreksi": "15:30", "id_shift": 2}),
            "SPD001",
        )
        .expect("koreksi");
        let reference = koreksi["id_referensi"]
            .as_str()
            .expect("referensi")
            .to_owned();

        let connection = storage::database(&state.data_dir).expect("db");
        let mode: String = connection
            .query_row(
                "SELECT mode_tugas FROM absensi_harian WHERE id_karyawan = 'K002' AND tanggal = '2026-08-15';",
                [],
                |row| row.get(0),
            )
            .expect("absensi pengganti");
        assert_eq!(
            mode, "PENGGANTI",
            "id_shift angka dari formulir wajib terbaca"
        );

        delete_correction(&state, &reference, "SPD001").expect("hapus koreksi");
        let sisa: i64 = connection
            .query_row(
                "SELECT (SELECT COUNT(*) FROM log_scan WHERE id_karyawan = 'K002' AND sumber_data = 'Koreksi Admin') + (SELECT COUNT(*) FROM absensi_harian WHERE id_karyawan = 'K002' AND tanggal = '2026-08-15');",
                [],
                |row| row.get(0),
            )
            .expect("sisa");
        assert_eq!(sisa, 0, "log koreksi mode pengganti wajib ikut terhapus");
    }

    #[test]
    fn import_tidak_hadir_tanpa_jam_kerja_dan_hapusnya_tidak_menyentuh_import_lain() {
        let (_directory, state) = fixture();
        let hasil = import_offline(
            &state,
            &[
                json!({"tanggal": "2026-08-20", "id_unik": "K001", "jam_masuk": "07:00",
                    "jam_pulang": "15:00", "status_kehadiran": "Alfa"}),
                json!({"tanggal": "2026-08-20", "id_unik": "K002", "jam_masuk": "07:00"}),
                json!({"tanggal": "2026-08-20", "id_unik": "K002", "jam_pulang": "15:00"}),
                json!({"tanggal": "2026-08-20", "id_unik": "K002", "jam_masuk": "ab:cd"}),
                json!({"tanggal": "2026-08-20", "id_unik": "K002", "jam_masuk": "07:00",
                    "status_kehadiran": "Libur"}),
            ],
            "SPD001",
        )
        .expect("import");
        assert_eq!(hasil["berhasil"], 3);
        assert_eq!(
            hasil["gagal"], 2,
            "jam rusak dan status asing wajib ditolak"
        );

        let connection = storage::database(&state.data_dir).expect("db");
        let (jam_masuk, jam_kerja, status_absen): (String, i64, String) = connection
            .query_row(
                "SELECT jam_masuk, jam_kerja, status_absen FROM absensi_harian WHERE id_karyawan = 'K001' AND tanggal = '2026-08-20';",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("absensi alfa");
        assert_eq!((jam_masuk.as_str(), jam_kerja), ("", 0));
        assert_eq!(status_absen, "Tidak Hadir");

        // Hapus import Masuk: log Pulang milik import lain wajib tetap ada.
        let event_masuk = hasil["results"][1]["eventKey"]
            .as_str()
            .expect("event")
            .to_owned();
        delete_import_offline(&state, &event_masuk, "SPD001").expect("hapus import");
        let sisa: Vec<String> = {
            let mut statement = connection
                .prepare("SELECT jenis_scan FROM log_scan WHERE id_karyawan = 'K002' AND tanggal_kerja = '2026-08-20';")
                .expect("query");
            statement
                .query_map([], |row| row.get(0))
                .expect("rows")
                .collect::<Result<_, _>>()
                .expect("collect")
        };
        assert_eq!(sisa, vec!["Pulang".to_owned()]);
        let (jam_masuk, status_absen): (String, String) = connection
            .query_row(
                "SELECT jam_masuk, status_absen FROM absensi_harian WHERE id_karyawan = 'K002' AND tanggal = '2026-08-20';",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("absensi k002");
        assert_eq!(
            (jam_masuk.as_str(), status_absen.as_str()),
            ("", "Perlu Verifikasi")
        );
    }

    /// IDENTIK dengan `FIXTURE_LAPORAN_KEHADIRAN` di `report.test.ts`.
    /// Senin: A dua sesi tepat waktu (sekali), B terlambat, C Sakit, D
    /// Dispensasi, E Alfa. Selasa: A sesi kedua terlambat, F Dispen, G Alfa
    /// sistem + scan Hadir, H Koreksi Admin "Hadir" tanpa jam. Minggu 4 Oktober
    /// di luar rentang. A aktif, B nonaktif tetapi punya catatan, Z nonaktif
    /// tanpa catatan. Libur 8 Oktober nonaktif; whitelist 1 November di luar
    /// rentang.
    const FIXTURE_LAPORAN_KEHADIRAN: &str = r#"
INSERT INTO absensi_harian (
  tanggal, id_karyawan, nama, kelas_divisi, jam_masuk, jam_pulang,
  status_kehadiran, status_absen, sumber, update_terakhir,
  menit_terlambat, id_shift, bulan, tahun, id_sesi
) VALUES
  ('2026-10-04', 'A', 'A', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-04 07:00:00', 0, 1, 'Oktober', 2026, 'a-04'),
  ('2026-10-05', 'A', 'A', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-05 07:00:00', 0, 1, 'Oktober', 2026, 'a-05-1'),
  ('2026-10-05', 'A', 'A', 'X', '', '15:00', 'Hadir', 'Pulang', 'Scanner', '2026-10-05 15:00:00', 0, 1, 'Oktober', 2026, 'a-05-2'),
  ('2026-10-05', 'B', 'B', 'X', '07:20', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-05 07:20:00', 20, 1, 'Oktober', 2026, 'b-05'),
  ('2026-10-05', 'C', 'C', 'X', '', '', 'Sakit', 'Izin', 'Koreksi Admin', '2026-10-05 08:00:00', 0, 1, 'Oktober', 2026, 'c-05'),
  ('2026-10-05', 'D', 'D', 'X', '', '', 'Dispensasi', 'Izin', 'Koreksi Admin', '2026-10-05 08:00:00', 0, 1, 'Oktober', 2026, 'd-05'),
  ('2026-10-05', 'E', 'E', 'X', '', '', 'Alfa', 'Alfa', 'Generate Sistem', '2026-10-05 23:00:00', 0, 1, 'Oktober', 2026, 'e-05'),
  ('2026-10-06', 'A', 'A', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-06 07:00:00', 0, 1, 'Oktober', 2026, 'a-06-1'),
  ('2026-10-06', 'A', 'A', 'X', '13:10', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-06 13:10:00', 10, 1, 'Oktober', 2026, 'a-06-2'),
  ('2026-10-06', 'F', 'F', 'X', '', '', 'Dispen', 'Izin', 'Koreksi Admin', '2026-10-06 08:00:00', 0, 1, 'Oktober', 2026, 'f-06'),
  ('2026-10-06', 'G', 'G', 'X', '', '', 'Alfa', 'Alfa', 'Generate Sistem', '2026-10-06 23:00:00', 0, 1, 'Oktober', 2026, 'g-06-1'),
  ('2026-10-06', 'G', 'G', 'X', '06:55', '', 'Hadir', 'Masuk', 'Scanner', '2026-10-06 06:55:00', 0, 1, 'Oktober', 2026, 'g-06-2'),
  ('2026-10-06', 'H', 'H', 'X', '', '', 'Hadir', 'Masuk', 'Koreksi Admin', '2026-10-06 09:00:00', 0, 1, 'Oktober', 2026, 'h-06');
INSERT INTO master_data (id_unik, kode_karyawan, nama, divisi, id_shift, status_aktif) VALUES
  ('A', 'K-A', 'Ani', 'X', 1, 'Aktif'),
  ('B', 'K-B', 'Budi', 'X', 1, 'Nonaktif'),
  ('Z', 'K-Z', 'Zaki', 'X', 1, 'Nonaktif');
INSERT INTO tbl_hari_libur (tanggal, nama_libur, status_aktif) VALUES
  ('2026-10-07', 'Libur Uji', 1),
  ('2026-10-08', 'Libur Nonaktif', 0);
INSERT INTO hari_libur_whitelist (id, scope_type, scope_value, tanggal_libur, keterangan, status_aktif) VALUES
  ('w-semua', 'DIVISI', 'X', NULL, NULL, 1),
  ('w-luar', 'SHIFT', '1', '2026-11-01', NULL, 1);
"#;

    /// IDENTIK dengan `FIXTURE_TOP_KARYAWAN` di `report.test.ts`.
    const FIXTURE_TOP_KARYAWAN: &str = r#"
INSERT INTO master_data (id_unik, kode_karyawan, nama, divisi, id_shift, status_aktif) VALUES
  ('T', 'K-T', 'Tono', 'X', 1, 'Aktif'),
  ('U', 'K-U', 'Umi', 'X', 1, 'Nonaktif');
INSERT INTO absensi_harian (
  tanggal, id_karyawan, nama, kelas_divisi, jam_masuk, jam_pulang,
  status_kehadiran, status_absen, sumber, update_terakhir,
  menit_terlambat, id_shift, bulan, tahun, id_sesi
) VALUES
  (date('now', '+7 hours'), 'T', 'Tono', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2000-01-01 07:00:00', 0, 1, 'X', 2000, 'top-t-1'),
  (date('now', '+7 hours'), 'T', 'Tono', 'X', '13:05', '', 'Hadir', 'Masuk', 'Scanner', '2000-01-01 13:05:00', 5, 1, 'X', 2000, 'top-t-2'),
  (date('now', '+7 hours'), 'U', 'Umi', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2000-01-01 07:00:00', 0, 1, 'X', 2000, 'top-u'),
  (date('now', '+7 hours'), 'C', 'C', 'X', '07:00', '', 'Hadir', 'Masuk', 'Scanner', '2000-01-01 07:00:00', 0, 1, 'X', 2000, 'top-c');
"#;

    fn database_laporan() -> (tempfile::TempDir, rusqlite::Connection) {
        let directory = tempdir().expect("temporary directory");
        storage::initialize(directory.path()).expect("local schema");
        let connection = storage::database(directory.path()).expect("local database");
        connection
            .execute_batch(FIXTURE_LAPORAN_KEHADIRAN)
            .expect("fixture laporan");
        (directory, connection)
    }

    #[test]
    fn rekap_per_tanggal_menghitung_satu_orang_sekali_per_hari() {
        let (_directory, connection) = database_laporan();
        assert_eq!(
            rekap_per_tanggal(&connection, "2026-10-05", "2026-10-11").expect("rekap"),
            vec![
                json!({"tanggal": "2026-10-05", "tepat_waktu": 1, "terlambat": 1, "sakit_izin": 2, "alfa": 1}),
                json!({"tanggal": "2026-10-06", "tepat_waktu": 2, "terlambat": 1, "sakit_izin": 1, "alfa": 0}),
            ]
        );
    }

    #[test]
    fn rekap_bulanan_dihitung_per_hari_bukan_per_sesi() {
        let (_directory, connection) = database_laporan();
        // Urutan angka sama dengan `report.test.ts`: hadir, menit telat,
        // frekuensi telat, sakit, izin, dispen, alfa.
        let baris = |id: &str, n: [i64; 7]| {
            json!({"idKaryawan": id, "nama": id, "divisi": "X", "totalHadir": n[0],
                "totalTerlambat": n[1], "frekuensiTelat": n[2], "totalSakit": n[3],
                "totalIzin": n[4], "totalDispen": n[5], "totalAlfa": n[6], "totalCuti": 0, "totalDinas": 0,
                "totalJamKerja": 0.0, "totalLembur": 0.0})
        };
        assert_eq!(
            rekap_bulanan(&connection, "Oktober", 2026, "").expect("rekap bulanan"),
            json!([
                baris("A", [3, 10, 1, 0, 0, 0, 0]),
                baris("B", [1, 20, 1, 0, 0, 0, 0]),
                baris("C", [0, 0, 0, 1, 0, 0, 0]),
                baris("D", [0, 0, 0, 0, 0, 1, 0]),
                baris("E", [0, 0, 0, 0, 0, 0, 1]),
                baris("F", [0, 0, 0, 0, 0, 1, 0]),
                baris("G", [1, 0, 0, 0, 0, 0, 0]),
                baris("H", [1, 0, 0, 0, 0, 0, 0]),
            ])
        );
        assert_eq!(
            rekap_bulanan(&connection, "Oktober", 2026, "Y").expect("rekap bulanan"),
            json!([])
        );
    }

    /// Kembar tes "pengajuan berlaku menang atas Alfa dan koreksi" (`report.test.ts`).
    #[test]
    fn rekap_bulanan_pengajuan_menang_atas_alfa_dan_koreksi() {
        let (_directory, connection) = database_laporan();
        connection
            .execute_batch(r#"INSERT INTO hr_pengajuan (id_pengajuan, id_karyawan, id_jenis, kelompok, potong_jatah, dampak_gaji, tanggal_mulai, tanggal_selesai, setengah_hari, alasan, sidik, diajukan_oleh, waktu_perangkat) VALUES
  ('p-e', 'E', 'jns-sakit', 'Sakit', 0, 'Dibayar', '2026-10-05', '2026-10-05', 0, 'Demam', 's-e', 'hrd', '2026-10-05 01:00:00'),
  ('p-d', 'D', 'jns-cuti-tahunan', 'Cuti', 1, 'Dibayar', '2026-10-05', '2026-10-06', 0, 'Mudik', 's-d', 'hrd', '2026-10-05 01:00:00'),
  ('p-c', 'C', 'jns-izin-dibayar', 'Izin', 0, 'Dibayar', '2026-10-05', '2026-10-05', 0, 'Bank', 's-c', 'hrd', '2026-10-05 01:00:00');
INSERT INTO hr_pengajuan_keputusan (id_keputusan, id_pengajuan, jenis, sidik, oleh, waktu_perangkat) VALUES
  ('k-e', 'p-e', 'Setujui', 's-e', 'hrd2', '2026-10-05 02:00:00'),
  ('k-d', 'p-d', 'Setujui', 's-d', 'hrd2', '2026-10-05 02:00:00'),
  ('k-c', 'p-c', 'Setujui', 'lama', 'hrd2', '2026-10-05 02:00:00');
"#)
            .expect("fixture pengajuan");
        let hasil = rekap_bulanan(&connection, "Oktober", 2026, "").expect("rekap bulanan");
        let cari = |id: &str| -> Value {
            hasil
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["idKaryawan"] == id)
                .cloned()
                .unwrap()
        };
        let angka = |b: &Value| -> Vec<i64> {
            ["totalSakit", "totalIzin", "totalDispen", "totalAlfa", "totalCuti"]
                .iter()
                .map(|k| b[*k].as_i64().unwrap())
                .collect()
        };
        // C: keputusan bersidik lama gugur, koreksi Sakit tetap.
        assert_eq!(angka(&cari("C")), vec![1, 0, 0, 0, 0]);
        assert_eq!(angka(&cari("D")), vec![0, 0, 0, 0, 1]);
        assert_eq!(angka(&cari("E")), vec![1, 0, 0, 0, 0]);
    }

    #[test]
    fn top_karyawan_hari_hadir_bulan_ini_hanya_aktif() {
        let (_directory, connection) = database_laporan();
        connection
            .execute_batch(FIXTURE_TOP_KARYAWAN)
            .expect("fixture top");
        let hasil: Vec<Value> = top_karyawan(&connection, 50)
            .expect("top")
            .as_array()
            .expect("array")
            .iter()
            .filter(|row| ["T", "U"].contains(&row["id_karyawan"].as_str().unwrap_or("")))
            .cloned()
            .collect();
        assert_eq!(
            hasil,
            vec![json!({"id_karyawan": "T", "nama": "Tono", "divisi": "X", "total_kehadiran": 1, "total_telat": 5})]
        );
    }

    #[test]
    fn rentang_laporan_dibatasi_92_hari() {
        // Vektor sama dengan `laporan-kehadiran.test.ts`.
        assert_eq!(validate_rentang_laporan("2026-10-01", "2026-10-01"), Ok(()));
        assert_eq!(validate_rentang_laporan("2026-10-01", "2026-12-31"), Ok(()));
        assert_eq!(
            validate_rentang_laporan("2026-10-01", "2027-01-01"),
            Err("Rentang laporan paling panjang 92 hari.".to_owned())
        );
        assert_eq!(
            validate_rentang_laporan("2026-10-02", "2026-10-01"),
            Err("Tanggal selesai tidak boleh sebelum tanggal mulai.".to_owned())
        );
        assert_eq!(
            validate_rentang_laporan("2026-02-30", "2026-03-01"),
            Err("Tanggal laporan tidak valid.".to_owned())
        );
    }

    #[test]
    fn laporan_kehadiran_menggabung_sesi_dan_menyaring_karyawan() {
        let directory = tempdir().expect("temporary directory");
        storage::initialize(directory.path()).expect("local schema");
        let connection = storage::database(directory.path()).expect("local database");
        connection
            .execute_batch(FIXTURE_LAPORAN_KEHADIRAN)
            .expect("fixture laporan");

        let hasil = laporan_kehadiran(&connection, "2026-10-05", "2026-10-08")
            .expect("laporan kehadiran");
        let karyawan: Vec<_> = hasil["karyawan"]
            .as_array()
            .expect("karyawan")
            .iter()
            .map(|k| json!([k["id"], k["aktif"]]))
            .collect();
        assert_eq!(karyawan, vec![json!(["A", 1]), json!(["B", 0])]);
        let hari = |id: &str, tanggal: &str, nilai: [i64; 6]| {
            json!({"id": id, "tanggal": tanggal, "hadir": nilai[0], "telat": nilai[1], "menit": nilai[1],
                "sakit": nilai[2], "izin": nilai[3], "dispensasi": nilai[4], "alfa": nilai[5]})
        };
        assert_eq!(
            hasil["hari"],
            json!([
                hari("A", "2026-10-05", [1, 0, 0, 0, 0, 0]),
                hari("A", "2026-10-06", [1, 10, 0, 0, 0, 0]),
                hari("B", "2026-10-05", [1, 20, 0, 0, 0, 0]),
                hari("C", "2026-10-05", [0, 0, 1, 0, 0, 0]),
                hari("D", "2026-10-05", [0, 0, 0, 0, 1, 0]),
                hari("E", "2026-10-05", [0, 0, 0, 0, 0, 1]),
                hari("F", "2026-10-06", [0, 0, 0, 0, 1, 0]),
                hari("G", "2026-10-06", [1, 0, 0, 0, 0, 1]),
                hari("H", "2026-10-06", [1, 0, 0, 0, 0, 0]),
            ])
        );
        assert_eq!(
            hasil["libur"],
            json!([{"tanggal": "2026-10-07", "nama": "Libur Uji"}])
        );
        let whitelist: Vec<_> = hasil["whitelist"]
            .as_array()
            .expect("whitelist")
            .iter()
            .map(|w| w["id"].clone())
            .collect();
        assert_eq!(whitelist, vec![json!("w-semua")]);
    }


    fn fixture() -> (tempfile::TempDir, DesktopState) {
        let directory = tempdir().expect("temporary directory");
        storage::initialize(directory.path()).expect("local schema");
        let connection = storage::database(directory.path()).expect("local database");
        connection
            .execute_batch(
                r#"
        INSERT INTO tbl_shift (
          id_shift, kode_shift, nama_shift, jam_masuk, jam_pulang,
          jam_kerja_normal_menit, istirahat_menit, awal_absen_menit, batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit
        ) VALUES 
          (1, 1, 'Shift Pagi', '07:00', '15:00', 420, 60, 120, 60, 15, 240),
          (2, 2, 'Shift Siang', '15:00', '23:00', 420, 60, 120, 60, 15, 240);
        INSERT INTO master_data (
          id_unik, kode_karyawan, nama, divisi, id_shift, status_aktif
        ) VALUES 
          ('K001', 'K001', 'Karyawan Test', 'Dapur', 1, 'Aktif'),
          ('K002', 'K002', 'Karyawan Pengganti', 'Dapur', 1, 'Aktif');
        INSERT INTO absensi_harian (
          tanggal, id_karyawan, nama, kelas_divisi, jam_masuk, jam_pulang,
          status_kehadiran, status_absen, keterangan, sumber, update_terakhir,
          menit_terlambat, menit_datang_awal, jam_kerja, lembur,
          jam_kerja_kurang, id_shift, bulan, tahun, id_sesi, mode_tugas,
          id_backup, id_karyawan_asal, tanggal_tugas
        ) VALUES (
          '2026-08-12', 'K001', 'Karyawan Test', 'Dapur',
          '2026-08-12 07:00:00', '2026-08-12 16:00:00', 'Hadir', 'Lengkap',
          'Pulang Lembur', 'Scanner', '2026-08-12 16:00:00', 0, 0,
          420, 60, 0, 1, 'Agustus', 2026, 'NORMAL-20260812-K001-1',
          'NORMAL', '', '', '2026-08-12'
        );
        INSERT INTO log_scan (
          timestamp_scan, tanggal_kerja, jam_scan, id_karyawan, nama, divisi,
          jenis_scan, status_proses, sumber_data, catatan_sistem, keterangan,
          menit_terlambat, menit_datang_awal, id_referensi, kode_operator
        ) VALUES (
          '2026-08-13 00:30:00', '2026-08-12', '00:30:00', 'K001',
          'Karyawan Test', 'Dapur', 'Pulang', 'Berhasil', 'Scanner',
          'Pulang shift malam', 'Pulang Lembur', 0, 0, '', 'SPD001'
        );
        "#,
            )
            .expect("dashboard seed");
        let state = DesktopState {
            server_origin: RwLock::new("http://localhost:3000".to_string()),
            offline_max_age_hours: 24,
            data_dir: directory.path().to_path_buf(),
            http: Client::new(),
            turso_config: RwLock::new(None),
            session: Mutex::new(None),
            vault_lock: Mutex::new(()),
        };
        (directory, state)
    }

    #[test]
    fn dashboard_reads_status_minutes_and_work_date_without_reinterpreting_them() {
        let (_directory, state) = fixture();
        let daily = dashboard_data(&state, "daily", &json!({"tanggal": "2026-08-12"}))
            .expect("daily report");
        let daily_row = daily
            .as_array()
            .and_then(|rows| rows.first())
            .expect("daily row");
        assert_eq!(daily_row["status_absen"], "Lengkap");
        assert_eq!(daily_row["jam_kerja"], 420);
        assert_eq!(daily_row["lembur"], 60);

        let monthly = dashboard_data(
            &state,
            "monthly",
            &json!({"bulan": "Agustus", "tahun": 2026}),
        )
        .expect("monthly report");
        let monthly_row = monthly
            .as_array()
            .and_then(|rows| rows.first())
            .expect("monthly row");
        assert_eq!(monthly_row["totalJamKerja"], 7.0);
        assert_eq!(monthly_row["totalLembur"], 1.0);

        let history = dashboard_data(&state, "scan-history", &json!({"tanggal": "2026-08-12"}))
            .expect("scan history");
        let history_row = history
            .as_array()
            .and_then(|rows| rows.first())
            .expect("history row");
        assert_eq!(history_row["tanggal_kerja"], "2026-08-12");
        assert_eq!(history_row["timestamp_scan"], "2026-08-13 00:30:00");
    }

    #[test]
    fn create_backup_and_correction_workflow_in_rust() {
        let (_directory, state) = fixture();

        // 1. Buat Penugasan Backup
        let backup_draft = json!({
            "tanggal_tugas": "15/08/2026",
            "id_karyawan_asal": "K001",
            "id_karyawan_pengganti": "K002",
            "id_shift_backup": 2,
            "alasan_backup": "Sakit",
            "kode_operator": "SPD001",
        });
        let backup_res = create_backup(&state, &backup_draft, "SPD001").expect("create backup");
        assert!(
            backup_res["sukses"].as_bool().unwrap_or(false),
            "backup harus sukses"
        );
        let id_backup = backup_res["id_backup"]
            .as_str()
            .expect("id_backup harus ada")
            .to_owned();

        // 2. Buat Koreksi Admin Entri Manual untuk Karyawan Pengganti (Shift 2)
        // Jam 15:30 seharusnya masuk ke window Shift 2 (15:00-23:00) bukan Shift 1 (07:00-15:00)
        let correction_draft = json!({
            "tanggal": "15/08/2026",
            "id_karyawan": "K002",
            "jenis_koreksi": "Terlambat",
            "jam_koreksi": "15:30",
            "keterangan_admin": "Koreksi manual hadir shift 2",
            "kode_operator": "SPD001",
            "id_shift": 2,
            "mode_tugas": "PENGGANTI",
        });
        let corr_res =
            create_correction(&state, &correction_draft, "SPD001").expect("create correction");
        assert!(
            corr_res["sukses"].as_bool().unwrap_or(false),
            "koreksi harus sukses"
        );

        // Verifikasi ke DB: absensi_harian harus mode PENGGANTI dengan shift 2
        let connection = storage::database(&state.data_dir).expect("db");
        let (mode, shift): (String, i64) = connection
            .query_row(
                "SELECT mode_tugas, id_shift FROM absensi_harian WHERE id_karyawan = 'K002' AND tanggal = '2026-08-15' LIMIT 1;",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("absensi harus ada setelah koreksi");
        assert_eq!(
            mode, "PENGGANTI",
            "mode_tugas harus PENGGANTI karena backup aktif"
        );
        assert_eq!(shift, 2, "id_shift harus 2 (shift backup)");
        assert_eq!(id_backup.is_empty(), false, "id_backup tidak boleh kosong");
    }

    #[test]
    fn import_offline_persists_separate_rows_for_normal_and_backup_shifts() {
        let (_directory, state) = fixture();

        // 1. Buat penugasan backup
        let backup_draft = json!({
            "tanggal_tugas": "2026-08-15",
            "id_karyawan_asal": "K001",
            "id_karyawan_pengganti": "K002",
            "id_shift_backup": 2,
            "kode_operator": "SPD001",
        });
        create_backup(&state, &backup_draft, "SPD001").expect("create backup");

        // 2. Import offline 2 baris (Shift 1 & Shift 2) pada tanggal yang sama
        let rows = vec![
            json!({
                "tanggal": "15/08/2026",
                "id_unik": "K002",
                "jam_masuk": "07:00",
                "jam_pulang": "15:00",
                "status_kehadiran": "Hadir",
            }),
            json!({
                "tanggal": "15/08/2026",
                "id_unik": "K002",
                "jam_masuk": "15:00",
                "jam_pulang": "23:00",
                "status_kehadiran": "Hadir",
            }),
        ];
        let import_res = import_offline(&state, &rows, "SPD001").expect("import offline");
        assert_eq!(import_res["berhasil"], 2);
        assert_eq!(import_res["gagal"], 0);
    }

    #[test]
    fn import_ulang_baris_sama_memakai_ulang_event_tanpa_dobel() {
        let (_directory, state) = fixture();
        let rows = vec![json!({
            "tanggal": "14/08/2026",
            "id_unik": "K001",
            "jam_masuk": "07:00",
            "jam_pulang": "15:00",
            "status_kehadiran": "Hadir",
        })];
        let pertama = import_offline(&state, &rows, "SPD001").expect("import pertama");
        let kedua = import_offline(&state, &rows, "SPD001").expect("import kedua");
        assert_eq!(pertama["berhasil"], 1, "{pertama}");
        assert_eq!(kedua["berhasil"], 1, "{kedua}");
        assert_eq!(pertama["results"][0]["eventKey"], kedua["results"][0]["eventKey"]);

        let connection = storage::database(&state.data_dir).expect("local database");
        let hitung = |sql: &str| -> i64 { connection.query_row(sql, [], |row| row.get(0)).expect(sql) };
        assert_eq!(
            hitung("SELECT COUNT(*) FROM import_offline WHERE id_unik = 'K001' AND tanggal = '2026-08-14';"),
            1
        );
        assert_eq!(
            hitung("SELECT COUNT(*) FROM log_scan WHERE id_karyawan = 'K001' AND tanggal_kerja = '2026-08-14';"),
            2,
            "satu Masuk dan satu Pulang"
        );
    }

    #[test]
    fn status_backup_dipelihara_saat_backup_dibuat_dan_dibatalkan() {
        let (_directory, state) = fixture();

        let res = create_backup(
            &state,
            &json!({
                "tanggal_tugas": "2026-08-15",
                "id_karyawan_asal": "K001",
                "id_karyawan_pengganti": "K002",
                "id_shift_backup": 2,
                "kode_operator": "SPD001",
            }),
            "SPD001",
        )
        .expect("create backup");
        let id_backup = res["id_backup"].as_str().expect("id_backup").to_owned();

        let baca = |state: &DesktopState, id: &str| -> String {
            let connection = storage::database(&state.data_dir).expect("local database");
            connection
                .query_row(
                    "SELECT COALESCE(status_backup, 'NORMAL') FROM master_data WHERE id_unik = ?;",
                    [id],
                    |row| row.get(0),
                )
                .expect("status backup")
        };

        // Pengganti ditandai BACKUP; karyawan asal tetap NORMAL.
        assert_eq!(baca(&state, "K002"), "BACKUP");
        assert_eq!(baca(&state, "K001"), "NORMAL");

        // master_data ikut disinkronkan, jadi perubahannya wajib punya outbox.
        {
            let connection = storage::database(&state.data_dir).expect("local database");
            let jumlah: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM desktop_sync_outbox WHERE domain = 'employee' AND operation = 'update' AND entity_key = 'K002';",
                    [],
                    |row| row.get(0),
                )
                .expect("outbox employee");
            assert_eq!(jumlah, 1);
        }

        super::cancel_backup(&state, &id_backup, "SPD001").expect("cancel backup");
        assert_eq!(baca(&state, "K002"), "NORMAL");
    }

    #[test]
    fn import_menghitung_telat_dari_jam_masuk() {
        let (_directory, state) = fixture();
        {
            // Shift malam 22:00 dengan batas tepat waktu 60 menit dan toleransi
            // terlambat 60 menit: tepat waktu 21:00–22:00, terlambat sejak
            // 22:00 dan masih diterima sampai 23:00.
            let connection = storage::database(&state.data_dir).expect("local database");
            connection
                .execute_batch(
                    r#"
        INSERT INTO tbl_shift (
          id_shift, kode_shift, nama_shift, jam_masuk, jam_pulang,
          jam_kerja_normal_menit, istirahat_menit, awal_absen_menit,
          batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit,
          buffer_shift_malam_menit
        ) VALUES (5, 5, 'Shift Malam', '22:00', '06:00', 420, 60, 120, 60, 60, 240, 120);
        UPDATE master_data SET id_shift = 5 WHERE id_unik = 'K001';
        "#,
                )
                .expect("seed shift malam");
        }

        // Lewat dari jam masuk + toleransi: import ditolak seperti scanner.
        let ditolak = vec![json!({
            "tanggal": "20/08/2026",
            "id_unik": "K001",
            "jam_masuk": "23:01",
            "status_kehadiran": "Hadir",
        })];
        let hasil = import_offline(&state, &ditolak, "SPD001").expect("import offline");
        assert_eq!(hasil["gagal"], 1, "import seharusnya ditolak: {hasil}");

        let rows = vec![json!({
            "tanggal": "20/08/2026",
            "id_unik": "K001",
            "jam_masuk": "22:10",
            "status_kehadiran": "Hadir",
        })];
        let hasil = import_offline(&state, &rows, "SPD001").expect("import offline");
        assert_eq!(hasil["gagal"], 0, "import ditolak: {hasil}");

        let connection = storage::database(&state.data_dir).expect("local database");
        let telat: i64 = connection
            .query_row(
                "SELECT menit_terlambat FROM absensi_harian WHERE id_karyawan = 'K001' AND tanggal = '2026-08-20';",
                [],
                |row| row.get(0),
            )
            .expect("baris absensi");
        // 22:10 - 22:00 = 10 menit, diukur dari jam masuk.
        assert_eq!(telat, 10);
    }

    #[test]
    fn import_di_jendela_tepat_waktu_tidak_telat() {
        let (_directory, state) = fixture();
        {
            let connection = storage::database(&state.data_dir).expect("local database");
            connection
                .execute_batch(
                    r#"
        INSERT INTO tbl_shift (
          id_shift, kode_shift, nama_shift, jam_masuk, jam_pulang,
          jam_kerja_normal_menit, istirahat_menit, awal_absen_menit,
          batas_masuk_menit, toleransi_masuk_menit, batas_pulang_menit,
          buffer_shift_malam_menit
        ) VALUES (5, 5, 'Shift Malam', '22:00', '06:00', 420, 60, 120, 60, 60, 240, 120);
        UPDATE master_data SET id_shift = 5 WHERE id_unik = 'K001';
        "#,
                )
                .expect("seed shift malam");
        }

        // Di jendela Tepat Waktu (21:00–22:00): 0 menit terlambat, dan menit
        // sebelum jam masuk tercatat sebagai datang awal.
        let rows = vec![json!({
            "tanggal": "20/08/2026",
            "id_unik": "K001",
            "jam_masuk": "21:30",
            "status_kehadiran": "Hadir",
        })];
        let hasil = import_offline(&state, &rows, "SPD001").expect("import offline");
        assert_eq!(hasil["gagal"], 0, "import ditolak: {hasil}");

        let connection = storage::database(&state.data_dir).expect("local database");
        let (telat, awal): (i64, i64) = connection
            .query_row(
                "SELECT menit_terlambat, menit_datang_awal FROM absensi_harian WHERE id_karyawan = 'K001' AND tanggal = '2026-08-20';",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("baris absensi");
        assert_eq!((telat, awal), (0, 30));
    }

    #[test]
    fn test_shift_multi_session_crud() {
        let (_directory, state) = fixture();

        // 1. Update Shift 2 dengan izinkan_multi_sesi = 1
        let shift2_draft = json!({
            "kode_shift": 2,
            "nama_shift": "Shift 2 Siang",
            "jam_masuk": "15:00",
            "jam_pulang": "23:00",
            "awal_absen_menit": 120,
            "batas_masuk_menit": 60,
            "toleransi_masuk_menit": 15,
            "jam_kerja_normal_menit": 480,
            "istirahat_menit": 60,
            "batas_pulang_menit": 240,
            "offset_istirahat_mulai": 240,
            "offset_generate_alfa": 180,
            "buffer_shift_malam_menit": 120,
            "izinkan_multi_sesi": 1,
        });
        super::super::operational::update_shift(&state, 2, &shift2_draft).expect("update shift 2");

        // 2. List shifts dan verifikasi izinkan_multi_sesi bernilai 1
        let shifts = super::super::operational::list_shifts(&state).expect("list shifts");
        let shift2 = shifts
            .as_array()
            .and_then(|arr| arr.iter().find(|s| s["id_shift"] == 2))
            .expect("shift 2 must exist");
        assert_eq!(
            shift2["izinkan_multi_sesi"], 1,
            "izinkan_multi_sesi must be 1"
        );
    }

    #[test]
    fn test_holiday_crud_and_alfa_settings() {
        let (_directory, state) = fixture();

        // 1. Create holiday
        let create_res = super::super::operational::create_holiday(
            &state,
            &json!({
                "tanggal": "2026-08-17",
                "nama_libur": "Hari Kemerdekaan RI",
                "jenis_libur": "Libur Nasional",
                "keterangan": "HUT RI ke-81",
                "status_aktif": 1,
            }),
        )
        .expect("create holiday");
        let id_libur = create_res["id_libur"].as_i64().expect("id_libur");

        // 2. List holidays
        let list = super::super::operational::list_holidays(&state).expect("list holidays");
        let list_arr = list.as_array().expect("array");
        assert_eq!(list_arr.len(), 1);
        assert_eq!(list_arr[0]["nama_libur"], "Hari Kemerdekaan RI");

        // 3. Update holiday
        super::super::operational::update_holiday(
            &state,
            id_libur,
            &json!({
                "tanggal": "2026-08-17",
                "nama_libur": "Hari Kemerdekaan RI",
                "jenis_libur": "Libur Nasional",
                "keterangan": "Updated",
                "status_aktif": 0,
            }),
        )
        .expect("update holiday");

        let list_after_update =
            super::super::operational::list_holidays(&state).expect("list holidays");
        assert_eq!(list_after_update.as_array().unwrap()[0]["status_aktif"], 0);

        // 4. Alfa settings
        let s1 = super::super::operational::get_alfa_settings(&state).expect("get alfa");
        assert_eq!(s1["enabled"], true);

        super::super::operational::save_alfa_settings(&state, false).expect("save alfa false");
        let s2 = super::super::operational::get_alfa_settings(&state).expect("get alfa");
        assert_eq!(s2["enabled"], false);

        // 5. Delete holiday
        super::super::operational::delete_holiday(&state, id_libur).expect("delete holiday");
        let list_empty = super::super::operational::list_holidays(&state).expect("list holidays");
        assert_eq!(list_empty.as_array().unwrap().len(), 0);
    }

    #[test]
    fn test_scanner_holiday_rejection() {
        let (_directory, state) = fixture();

        // Divisi wajib terdaftar di master HRIS (v36).
        super::super::hris::simpan_master(
            &state,
            &super::super::hris::MASTER_DIVISI,
            &json!({ "nama": "Produksi" }),
        )
        .expect("divisi");

        // Add employee
        let emp_res = super::super::operational::create_employee(
            &state,
            &json!({
                "id_unik": "EMP_LIBUR_01",
                "kode_karyawan": "KW_LIBUR",
                "nama": "Karyawan Libur",
                "divisi": "Produksi",
                "id_shift": 1,
            }),
        )
        .expect("create employee");
        let token = emp_res["token_absensi"].as_str().unwrap();

        // Create active holiday on 2026-08-17
        let _ = super::super::operational::create_holiday(
            &state,
            &json!({
                "tanggal": "2026-08-17",
                "nama_libur": "HUT RI",
                "jenis_libur": "Libur Nasional",
                "status_aktif": 1,
            }),
        )
        .expect("create holiday");

        // Submit scan on holiday
        let moment = super::super::time_policy::LocalMoment {
            timestamp: "2026-08-17 07:00:00".to_owned(),
            date: "2026-08-17".to_owned(),
            time: "07:00:00".to_owned(),
        };
        let scan_res = super::super::scanner::submit_at(
            &state,
            &json!({
                "qrContent": format!("EMP_LIBUR_01|{token}"),
            }),
            "OP001",
            moment,
        )
        .expect("scanner submit");

        assert_eq!(scan_res["status"], "Ditolak");
        assert!(scan_res["pesan"]
            .as_str()
            .unwrap()
            .contains("Hari Libur (HUT RI - Libur Nasional)"));
    }
}
