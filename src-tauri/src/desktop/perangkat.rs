//! Daftar perangkat terdaftar dan sakelar cabut (audit keamanan Fase 1b, T-18).
//!
//! sqld dan Turso tidak bisa mencabut SATU token: semua perangkat memakai
//! token yang sama. Yang bisa dilakukan aplikasi: setiap perangkat melapor ke
//! tabel cloud-only `perangkat_terdaftar` (kode perangkat dari lisensi, yang
//! berbasis perangkat keras dan tetap sama walau aplikasi dipasang ulang), dan
//! perangkat yang ditandai dicabut menghapus sesi serta vault token-nya sendiri
//! pada siklus sync berikutnya.
//!
//! Batasnya: ini menghentikan orang yang menemukan perangkat hilang, bukan
//! orang yang sudah sempat menyalin token. Untuk itu kunci database diganti
//! (`deploy/README.md`).
//!
//! SQL `SQL_DAFTAR`, `SQL_CABUT`, dan `SQL_PULIHKAN` dieja kembar di
//! `src/lib/validations/perangkat.ts`; tes TS memeriksanya harfiah.

use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{json, Value};

use super::{config::DesktopState, license, models::CommandError, secrets, storage};

pub const SQL_DAFTAR: &str = "SELECT kode_perangkat, nama, platform, operator_terakhir, terakhir_terlihat, dicabut_pada, dicabut_oleh, alasan_cabut FROM perangkat_terdaftar ORDER BY (dicabut_pada IS NOT NULL), terakhir_terlihat DESC LIMIT 500;";
pub const SQL_CABUT: &str = "UPDATE perangkat_terdaftar SET dicabut_pada = datetime('now', '+7 hours'), dicabut_oleh = ?, alasan_cabut = ? WHERE kode_perangkat = ? AND dicabut_pada IS NULL;";
pub const SQL_PULIHKAN: &str = "UPDATE perangkat_terdaftar SET dicabut_pada = NULL, dicabut_oleh = NULL, alasan_cabut = NULL WHERE kode_perangkat = ?;";
const SQL_LAPOR: &str = "INSERT INTO perangkat_terdaftar (kode_perangkat, nama, platform, operator_terakhir, terakhir_terlihat, created_at) VALUES (?, ?, ?, ?, datetime('now', '+7 hours'), datetime('now', '+7 hours')) ON CONFLICT(kode_perangkat) DO UPDATE SET nama = excluded.nama, platform = excluded.platform, operator_terakhir = COALESCE(excluded.operator_terakhir, perangkat_terdaftar.operator_terakhir), terakhir_terlihat = excluded.terakhir_terlihat;";
const SQL_STATUS: &str =
    "SELECT dicabut_pada FROM perangkat_terdaftar WHERE kode_perangkat = ? LIMIT 1;";

/// Panjang alasan pencabutan. Sama dengan `ALASAN_CABUT_MIN/MAKS` di
/// `validations/perangkat.ts`.
pub const ALASAN_CABUT_MIN: usize = 3;
pub const ALASAN_CABUT_MAKS: usize = 200;

/// Jeda minimum antarlaporan. Siklus sync bisa berjalan tiap beberapa detik;
/// melapor sekali per lima menit cukup, dan itu juga batas waktu sampai
/// perangkat yang dicabut menyadarinya.
const JEDA_LAPOR_DETIK: i64 = 300;
static LAPOR_TERAKHIR: AtomicI64 = AtomicI64::new(0);

pub fn validasi_alasan(alasan: &str) -> Result<String, CommandError> {
    let alasan = alasan.trim();
    let panjang = alasan.chars().count();
    if !(ALASAN_CABUT_MIN..=ALASAN_CABUT_MAKS).contains(&panjang) {
        return Err(CommandError::new(
            "VALIDATION_ERROR",
            "Alasan pencabutan wajib diisi, 3–200 karakter.",
        ));
    }
    Ok(alasan.to_owned())
}

fn validasi_kode(kode: &str) -> Result<String, CommandError> {
    let kode = kode.trim();
    if kode.is_empty() || kode.chars().count() > 128 {
        return Err(CommandError::new(
            "VALIDATION_ERROR",
            "Kode perangkat tidak valid.",
        ));
    }
    Ok(kode.to_owned())
}

/// Hapus kredensial database dari perangkat ini: vault, salinan lama di
/// `system_settings`, dan konfigurasi di memori. Dipakai tombol reset di
/// Pengaturan dan pencabutan perangkat.
pub fn lupakan_database(state: &DesktopState) -> Result<(), CommandError> {
    secrets::clear_turso_config(state)?;
    storage::set_system_setting(&state.data_dir, "turso_database_url", "")?;
    storage::set_system_setting(&state.data_dir, "turso_auth_token", "")?;
    storage::set_system_setting(&state.data_dir, "turso_database_provider", "")?;
    storage::set_system_setting(&state.data_dir, "turso_allow_insecure_transport", "")?;
    *state
        .turso_config
        .write()
        .map_err(|_| CommandError::internal())? = None;
    Ok(())
}

/// Laporkan perangkat ini ke cloud dan, bila sudah dicabut, lepaskan sesi
/// serta token-nya. Dipanggil di akhir setiap siklus sync.
///
/// Sengaja tidak mengembalikan error, sama seperti `enforce_rbac_revision`:
/// kegagalan jaringan tidak boleh menjatuhkan sync, apalagi menghapus token.
/// Token hanya dihapus ketika cloud menjawab dengan pasti bahwa perangkat ini
/// dicabut.
pub async fn tegakkan(state: &DesktopState) {
    let Some(config) = state.turso_config() else {
        return;
    };
    // Mode Database Lokal: tidak ada database bersama yang perlu dijaga.
    if config.provider.is_local_file() {
        return;
    }
    let sekarang = storage::now_epoch_seconds();
    let terakhir = LAPOR_TERAKHIR.load(Ordering::Acquire);
    if sekarang - terakhir < JEDA_LAPOR_DETIK {
        return;
    }
    let Ok(dicabut) = laporkan(state).await else {
        return;
    };
    LAPOR_TERAKHIR.store(sekarang, Ordering::Release);
    if dicabut {
        lepaskan(state);
    }
}

async fn laporkan(state: &DesktopState) -> Result<bool, CommandError> {
    let kode = license::current_device_code(state)?;
    let nama = license::device_name().unwrap_or_default();
    let operator = state.session.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .map(|session| session.operator.username.clone())
    });
    let turso = state.get_turso_client()?;
    turso
        .query_one(
            SQL_LAPOR,
            vec![
                json!(kode),
                json!(nama),
                json!(std::env::consts::OS),
                json!(operator),
            ],
        )
        .await?;
    let dicabut = turso
        .query_one(SQL_STATUS, vec![json!(kode)])
        .await?
        .to_objects()
        .into_iter()
        .next()
        .and_then(|row| row.get("dicabut_pada").cloned())
        .is_some_and(|value| value.as_str().is_some_and(|text| !text.trim().is_empty()));
    Ok(dicabut)
}

fn lepaskan(state: &DesktopState) {
    if let Ok(mut guard) = state.session.lock() {
        *guard = None;
    }
    let _ = lupakan_database(state);
    storage::audit(&state.data_dir, None, "device-revoked", None);
}

pub async fn daftar(state: &DesktopState) -> Result<Value, CommandError> {
    let kode_ini = license::current_device_code(state).unwrap_or_default();
    let baris = state
        .get_turso_client()?
        .query_one(SQL_DAFTAR, vec![])
        .await?
        .to_objects()
        .into_iter()
        .map(|row| {
            let ini = row.get("kode_perangkat").and_then(Value::as_str) == Some(kode_ini.as_str());
            let mut objek = row.into_iter().collect::<serde_json::Map<_, _>>();
            objek.insert("perangkat_ini".to_owned(), json!(ini));
            Value::Object(objek)
        })
        .collect::<Vec<_>>();
    Ok(json!(baris))
}

pub async fn cabut(
    state: &DesktopState,
    oleh: &str,
    kode: &str,
    alasan: &str,
) -> Result<Value, CommandError> {
    let kode = validasi_kode(kode)?;
    let alasan = validasi_alasan(alasan)?;
    if license::current_device_code(state).ok().as_deref() == Some(kode.as_str()) {
        return Err(CommandError::new(
            "VALIDATION_ERROR",
            "Perangkat yang sedang dipakai tidak bisa dicabut dari sini.",
        ));
    }
    state
        .get_turso_client()?
        .query_one(SQL_CABUT, vec![json!(oleh), json!(alasan), json!(kode)])
        .await?;
    Ok(json!({ "sukses": true }))
}

pub async fn pulihkan(state: &DesktopState, kode: &str) -> Result<Value, CommandError> {
    let kode = validasi_kode(kode)?;
    state
        .get_turso_client()?
        .query_one(SQL_PULIHKAN, vec![json!(kode)])
        .await?;
    Ok(json!({ "sukses": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vektor yang sama dengan `validations/perangkat.test.ts`.
    #[test]
    fn alasan_cabut_3_sampai_200_karakter() {
        for salah in ["", "  ", "ab", " ab ", &"x".repeat(201)] {
            assert!(validasi_alasan(salah).is_err(), "{salah:?}");
        }
        assert_eq!(validasi_alasan("  HP hilang  ").expect("sah"), "HP hilang");
        assert!(validasi_alasan(&"é".repeat(200)).is_ok());
    }
}
