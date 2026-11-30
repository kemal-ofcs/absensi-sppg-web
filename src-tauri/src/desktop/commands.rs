use base64::prelude::*;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};
use zeroize::Zeroizing;

use super::{
    portability,
    administration,
    config::DesktopState,
    accounting, cicilan, driver, face_match, hr_keluar, hr_kinerja, hr_pelatihan, hr_pengajuan, hr_rekrutmen, hris, inventory, inventory_pengajuan, license, loan, transfer,
    tutup_buku,
    models::{
        CommandError, DesktopLoginResult, DesktopRuntimeStatus, DesktopSession, DesktopSyncStatus,
        OperatorUser, SessionMode,
    },
    operational, pemisahan_tugas, perangkat,
    scanner, secrets, storage, sync, turso,
};

/// Sesi login yang sah, tanpa menuntut izin tertentu.
///
/// Dipakai tindakan yang hanya menyentuh akun milik pemanggil sendiri —
/// mendaftarkan atau mematikan verifikasi dua langkahnya sendiri. Memaksakan
/// sebuah izin di sini akan salah: setiap operator berhak mengamankan akunnya,
/// termasuk role paling terbatas sekalipun.
pub(crate) fn require_session(state: &DesktopState) -> Result<OperatorUser, CommandError> {
    let session = state.session.lock().map_err(|_| CommandError::internal())?;
    let session = session.as_ref().ok_or_else(|| {
        CommandError::new(
            "DESKTOP_SESSION_MISSING",
            "Session Desktop tidak tersedia. Silakan login kembali.",
        )
    })?;
    Ok(session.operator.clone())
}

// `pub(crate)`, bukan privat: build Mobile punya perintah yang tidak ada
// padanannya di Desktop (`share.rs`), dan perintah itu wajib melewati gerbang
// izin yang SAMA. Menyalin logikanya ke sana akan membuat dua gerbang yang
// cepat atau lambat berbeda.
pub(crate) fn require_permission(
    state: &DesktopState,
    permission: &str,
) -> Result<OperatorUser, CommandError> {
    require_any_permission(state, &[permission])
}

/// Penanda command yang sengaja bisa dipanggil tanpa sesi (layar login,
/// provisioning, lupa password, aktivasi lisensi).
///
/// Tidak memeriksa apa pun. Gunanya membuat keputusan "tanpa sesi" tertulis
/// di badan command beserta alasannya, sehingga `audit:command-guard` bisa
/// membedakannya dari command yang lupa dijaga, dan reviewer melihatnya.
#[inline(always)]
pub(crate) fn akses_publik(_alasan: &'static str) {}

// Gerbang izin TUNGGAL untuk seluruh command, termasuk administrasi payroll:
// mode baca-saja lisensi ditegakkan di sini, sehingga command yang memakai
// gerbang lain akan lolos darinya.
pub(crate) fn require_any_permission(
    state: &DesktopState,
    permissions: &[&str],
) -> Result<OperatorUser, CommandError> {
    let mut session = state.session.lock().map_err(|_| CommandError::internal())?;
    let session = session.as_mut().ok_or_else(|| {
        CommandError::new(
            "DESKTOP_SESSION_MISSING",
            "Session Desktop tidak tersedia. Silakan login kembali.",
        )
    })?;
    if !session.operator.is_superadmin
        && !session
            .operator
            .permissions
            .iter()
            .any(|key| permissions.contains(&key.as_str()))
    {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Akses ditolak untuk tindakan ini.",
        ));
    }
    tolak_personil_nonaktif(state, &session.operator)?;
    license::enforce_any(state, &mut session.license, permissions)?;
    Ok(session.operator.clone())
}

/// Akun yang tertaut ke personil nonaktif (mis. sudah keluar) tidak boleh
/// bekerja lagi, juga pada sesi yang masih terbuka dan sesi offline (PRD HRIS
/// §20.4, Q-70). Login online sudah menolaknya di database; ini padanannya di
/// SQLite perangkat. Personil yang belum tertarik ke perangkat tidak ditolak.
fn tolak_personil_nonaktif(state: &DesktopState, operator: &OperatorUser) -> Result<(), CommandError> {
    let Some(id_karyawan) = operator.id_karyawan.as_deref().filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let nonaktif: bool = storage::database(&state.data_dir)?
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM master_data WHERE id_unik = ?1 AND COALESCE(status_aktif, 'Aktif') <> 'Aktif');",
            [id_karyawan],
            |row| row.get(0),
        )
        .map_err(|_| CommandError::internal())?;
    if nonaktif {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Data personil akun ini nonaktif.",
        ));
    }
    Ok(())
}

fn ensure_login_not_locked(state: &DesktopState, identifier: &str) -> Result<(), CommandError> {
    if let Some(seconds) = storage::login_lock_remaining(&state.data_dir, identifier)? {
        return Err(CommandError::new(
            "LOGIN_RATE_LIMITED",
            format!(
                "Terlalu banyak percobaan login. Coba kembali dalam {} menit {} detik.",
                seconds / 60,
                seconds % 60
            ),
        ));
    }
    Ok(())
}

fn reject_login(state: &DesktopState, identifier: &str) -> Result<(), CommandError> {
    if let Some(seconds) = storage::record_failed_login(&state.data_dir, identifier)? {
        return Err(CommandError::new(
            "LOGIN_RATE_LIMITED",
            format!(
                "Terlalu banyak percobaan login. Coba kembali dalam {} menit {} detik.",
                seconds / 60,
                seconds % 60
            ),
        ));
    }
    Ok(())
}

#[tauri::command]
pub fn desktop_get_session(
    state: State<'_, DesktopState>,
) -> Result<Option<OperatorUser>, CommandError> {
    akses_publik("layar login menanyakan apakah sudah ada sesi");
    let session = state.session.lock().map_err(|_| CommandError::internal())?;
    Ok(session.as_ref().map(|session| session.operator.clone()))
}

#[tauri::command]
pub fn desktop_get_runtime_status(
    state: State<'_, DesktopState>,
) -> Result<DesktopRuntimeStatus, CommandError> {
    akses_publik("status runtime dibaca sebelum login");
    let session = state.session.lock().map_err(|_| CommandError::internal())?;
    Ok(DesktopRuntimeStatus {
        configured: true,
        server_origin: state.server_origin(),
        offline_max_age_hours: state.offline_max_age_hours,
        has_active_session: session.is_some(),
        mode: session.as_ref().map(|session| session.mode),
    })
}

/// Status lisensi perangkat ini. Sengaja tanpa sesi: layar login perlu tahu
/// apakah harus menampilkan layar aktivasi (beserta nama dan kode perangkat)
/// sebelum siapa pun bisa masuk.
#[tauri::command]
pub async fn desktop_get_license_status(
    state: State<'_, DesktopState>,
) -> Result<license::LicenseStatus, CommandError> {
    akses_publik("layar aktivasi lisensi tampil sebelum login");
    license::status(&state).await
}

/// Pasang lisensi. Tanpa sesi hanya bila lisensi saat ini tidak aktif penuh
/// (belum ada, tidak sah, perangkat tidak terdaftar, atau baca-saja);
/// mengganti lisensi yang masih aktif menuntut Superadmin.
#[tauri::command]
pub async fn desktop_install_license(
    state: State<'_, DesktopState>,
    license: String,
) -> Result<license::LicenseStatus, CommandError> {
    akses_publik("aktivasi sebelum ada yang bisa login; mengganti lisensi aktif dicek di license::install");
    license::install(&state, &license).await
}

#[tauri::command]
pub async fn desktop_get_bootstrap_status(
    state: State<'_, DesktopState>,
) -> Result<turso::BootstrapStatus, CommandError> {
    akses_publik("layar provisioning Superadmin pertama");
    // Perintah ini menentukan apakah layar provisioning muncul, jadi ia tidak
    // boleh gagal keras. Sebelumnya, database cloud yang mati/terhapus membuat
    // perintah ini mengembalikan Err, frontend menelannya menjadi `null`, dan
    // perangkat terkunci selamanya di layar login tanpa jalan kembali ke
    // provisioning. Sekarang kegagalan koneksi dilaporkan sebagai status.
    match state.get_turso_client() {
        Ok(client) => {
            let origin = state.server_origin();
            match client.bootstrap_status().await {
                Ok(status) => Ok(status),
                Err(error) => Ok(turso::BootstrapStatus::unreachable(origin, &error)),
            }
        }
        Err(error) if error.code == "TURSO_NOT_CONFIGURED" => Ok(turso::BootstrapStatus {
            configured: false,
            required: true,
            server_origin: String::new(),
            reachable: false,
            message: Some(error.message),
        }),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub async fn desktop_bootstrap_superadmin(
    state: State<'_, DesktopState>,
    draft: turso::BootstrapSuperadminDraft,
    database_url: Option<String>,
    auth_token: Option<String>,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
    license: Option<String>,
) -> Result<Value, CommandError> {
    akses_publik("provisioning Superadmin pertama, dijaga jendela bootstrap");
    if state
        .session
        .lock()
        .map_err(|_| CommandError::internal())?
        .is_some()
    {
        return Err(CommandError::new(
            "TURSO_BOOTSTRAP_CLOSED",
            "Bootstrap hanya tersedia sebelum sesi pengguna aktif.",
        ));
    }
    // Lisensi diverifikasi SEBELUM Superadmin dibuat: lisensi yang ditolak
    // setelahnya meninggalkan database yang tidak bisa dipakai login sekaligus
    // tidak bisa diprovisioning ulang.
    let license_text = license::bootstrap_license_text(&state, license)?;
    let device_code = license::current_device_code(&state)?;

    // Kredensial dari form SELALU menang atas kredensial yang sudah tersimpan.
    // Dulu cabang "sudah terkonfigurasi" langsung memakai klien vault dan
    // membuang `database_url`/`auth_token` yang baru saja diketik, sehingga
    // pengguna yang mengarahkan aplikasi ke database Turso baru justru
    // memprovisioning database lama — yang bahkan mungkin sudah dihapus.
    // `resolve_bootstrap_turso_config` memakai vault hanya bila form dikosongkan.
    let config = resolve_bootstrap_turso_config(
        &state,
        database_url,
        auth_token,
        provider,
        allow_insecure_transport,
    )?;
    let client = turso::TursoClient::from_config(&config, state.http.clone())?;
    let status = client.bootstrap_status().await?;
    // Kode pemulihan hanya bisa dibaca SEKALI — database memegang hash-nya saja.
    // Karena itu ia ikut dalam balasan ini, dan layar bootstrap wajib
    // menampilkannya sampai pengguna menyatakan sudah menyimpannya.
    let recovery_codes = if status.required {
        license::check_installable(&license_text, &device_code)?;
        let codes = client.bootstrap_superadmin(draft).await?;
        license::store_bootstrap_license(&state, &client, &license_text).await?;
        codes
    } else {
        // Database yang sudah berisi: lisensinya (bila ada) sudah di sana, dan
        // yang belum berlisensi ditangani layar lisensi sebelum login.
        Vec::new()
    };
    state.set_database_config(&config)?;
    let _ = sync::pull_snapshot(&state).await;
    storage::audit(&state.data_dir, None, "bootstrap-superadmin-success", None);
    Ok(json!({ "sukses": true, "recoveryCodes": recovery_codes }))
}

fn ensure_bootstrap_window_open(state: &DesktopState) -> Result<(), CommandError> {
    if state
        .session
        .lock()
        .map_err(|_| CommandError::internal())?
        .is_some()
    {
        return Err(CommandError::new(
            "TURSO_BOOTSTRAP_CLOSED",
            "Pemeriksaan database provisioning hanya tersedia sebelum sesi pengguna aktif.",
        ));
    }
    Ok(())
}

/// Resolusi kredensial untuk pemeriksaan provisioning: pakai input form bila diisi,
/// selain itu jatuh ke konfigurasi vault yang sudah tersimpan. Token yang sudah ada
/// di vault tidak pernah dikirim balik ke frontend, jadi field kosong = pakai token lama.
fn resolve_bootstrap_turso_config(
    state: &DesktopState,
    database_url: Option<String>,
    auth_token: Option<String>,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
) -> Result<turso::TursoConfig, CommandError> {
    let url = database_url.unwrap_or_default().trim().to_owned();
    let token = auth_token.unwrap_or_default().trim().to_owned();
    let stored = state.turso_config();

    // Provider yang tidak dikirim frontend mewarisi pilihan yang sudah tersimpan;
    // instalasi lama yang belum punya konfigurasi apa pun tetap jatuh ke Turso.
    //
    // WAJIB ditentukan SEBELUM alamat kosong ditolak di bawah: Mode Database
    // Lokal memang tidak punya alamat, dan formulirnya sengaja tidak menampilkan
    // kolom itu. Versi sebelumnya memeriksa alamat lebih dulu, sehingga
    // provisioning perangkat baru dalam mode lokal selalu berhenti dengan
    // "Alamat database wajib diisi" — menuntut sesuatu yang tidak pernah bisa
    // diisi pengguna.
    let requested_provider = provider
        .or_else(|| stored.as_ref().map(|config| config.provider))
        .unwrap_or_default();

    if requested_provider.is_local_file() {
        // Lokasi berkas hub ditentukan di sini persis seperti pada
        // `set_database_config`, supaya kedua pintu masuk konfigurasi memakai
        // lokasi bawaan yang sama. Alamat yang dikirim eksplisit tetap
        // dihormati, agar hub bisa ditaruh di drive lain.
        let path = if url.is_empty() {
            state.local_hub_path().to_string_lossy().into_owned()
        } else {
            url
        };
        return Ok(turso::TursoConfig::new(
            path,
            String::new(),
            turso::DatabaseProvider::LocalFile,
            false,
        ));
    }

    if url.is_empty() {
        return stored.ok_or_else(|| {
            CommandError::new(
                "TURSO_NOT_CONFIGURED",
                "Alamat database wajib diisi untuk memeriksa database.",
            )
        });
    }

    let provider = requested_provider;
    let allow_insecure_transport = allow_insecure_transport
        .or_else(|| {
            stored
                .as_ref()
                .map(|config| config.allow_insecure_transport)
        })
        .unwrap_or(false);

    // Token kosong berarti "pakai token vault", tapi hanya bila URL-nya memang
    // database yang sama. Perbandingan wajib ternormalisasi: versi lama menyamakan
    // string mentah, sehingga mengetik `https://x` untuk vault yang menyimpan
    // `libsql://x` membuang token yang sebenarnya masih berlaku dan memunculkan
    // "Auth Token wajib diisi" pada database yang sudah terhubung.
    let token = if token.is_empty() {
        stored
            .as_ref()
            .filter(|config| config.matches_url(&url))
            .map(|config| config.auth_token.clone())
            .unwrap_or_default()
    } else {
        token
    };

    let config = turso::TursoConfig::new(url, token, provider, allow_insecure_transport);
    // Server libSQL sendiri di LAN boleh tanpa autentikasi; hanya endpoint yang
    // benar-benar terekspos internet yang wajib bertoken.
    if config.auth_token.trim().is_empty() && config.requires_auth_token() {
        return Err(CommandError::new(
            "TURSO_TOKEN_REQUIRED",
            "Auth Token wajib diisi untuk memeriksa database ini.",
        ));
    }
    Ok(config)
}

#[tauri::command]
pub async fn desktop_check_bootstrap_database(
    state: State<'_, DesktopState>,
    database_url: Option<String>,
    auth_token: Option<String>,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
) -> Result<turso::DatabaseCheckResult, CommandError> {
    akses_publik("provisioning, dijaga ensure_bootstrap_window_open");
    ensure_bootstrap_window_open(&state)?;
    let config = resolve_bootstrap_turso_config(
        &state,
        database_url,
        auth_token,
        provider,
        allow_insecure_transport,
    )?;
    let origin = config
        .normalized_url()
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    let client = match turso::TursoClient::from_config(&config, state.http.clone()) {
        Ok(client) => client,
        Err(error) => return Ok(turso::DatabaseCheckResult::unreachable(origin, &error)),
    };
    match client.inspect_database().await {
        Ok(check) => Ok(check),
        Err(error) => Ok(turso::DatabaseCheckResult::unreachable(origin, &error)),
    }
}

/// Menyimpan kredensial database yang sudah punya Superadmin aktif tanpa membuat akun baru.
#[tauri::command]
pub async fn desktop_link_bootstrap_database(
    state: State<'_, DesktopState>,
    database_url: Option<String>,
    auth_token: Option<String>,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
) -> Result<turso::DatabaseCheckResult, CommandError> {
    akses_publik("provisioning, dijaga ensure_bootstrap_window_open");
    ensure_bootstrap_window_open(&state)?;
    let config = resolve_bootstrap_turso_config(
        &state,
        database_url,
        auth_token,
        provider,
        allow_insecure_transport,
    )?;
    let client = turso::TursoClient::from_config(&config, state.http.clone())?;
    let check = client.inspect_database().await?;
    if !check.superadmin_exists {
        return Err(CommandError::new(
            "TURSO_SUPERADMIN_MISSING",
            "Database ini belum memiliki Superadmin aktif. Lanjutkan provisioning untuk membuat akun pertama.",
        ));
    }
    // SEBELUM pull: pull menimpa setting lokal dengan isi database, termasuk
    // lisensi yang dipasang di layar aktivasi sebelum provisioning.
    if let Err(error) = license::publish_local_if_cloud_missing(&state, &client).await {
        eprintln!("[link-database] Lisensi lokal gagal dibawa ke database: {}", error.code);
    }
    state.set_database_config(&config)?;
    let _ = sync::pull_snapshot(&state).await;
    storage::audit(&state.data_dir, None, "bootstrap-database-linked", None);
    Ok(check)
}

/// Bolehkah akun ini masuk lewat jalur offline?
///
/// Jalur offline hanya memeriksa username + password terhadap snapshot vault.
/// Untuk akun ber-2FA itu berarti faktor kedua hilang seluruhnya, sehingga
/// perangkat yang punya cache offline justru menjadi cara termudah melewatinya.
///
/// Rahasia TOTP SENGAJA tidak ikut disimpan di vault supaya bisa diverifikasi
/// offline: vault dibuka dengan password akun itu sendiri, jadi penyerang yang
/// berhasil membukanya sudah melewati faktor pertama — menyimpan rahasianya di
/// sana membuat faktor kedua tidak menambah perlindungan apa pun. Yang benar
/// adalah menolak, lalu meminta satu kali koneksi.
///
/// Catatan: pada Mode Database Lokal batasan ini tidak pernah terasa, karena
/// `authenticate_operator` berjalan penuh terhadap berkas lokal — termasuk
/// verifikasi TOTP-nya.
fn assert_offline_login_allowed(operator: &OperatorUser) -> Result<(), CommandError> {
    if operator.totp_enabled {
        return Err(CommandError::new(
            "TOTP_REQUIRED_ONLINE",
            "Akun ini memakai verifikasi dua langkah, sehingga kodenya tidak dapat diperiksa saat perangkat sedang offline. Sambungkan perangkat ke database sekali untuk masuk.",
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn desktop_login(
    state: State<'_, DesktopState>,
    identifier: String,
    password: String,
    totp_code: Option<String>,
) -> Result<DesktopLoginResult, CommandError> {
    akses_publik("login");
    let identifier = identifier.trim().to_owned();
    if identifier.len() < 3 || identifier.len() > 64 || password.len() > 256 {
        return Err(CommandError::new(
            "LOGIN_REJECTED",
            "Username atau password tidak sesuai.",
        ));
    }
    ensure_login_not_locked(&state, &identifier)?;
    // Lisensi diperiksa SEBELUM kredensial, satu kali untuk jalur Turso, server
    // aplikasi, dan offline sekaligus. Statusnya sudah terbuka lewat
    // `desktop_get_license_status`, jadi urutan ini tidak membocorkan apa pun.
    let license_grant = license::gate_login(&state).await?;
    let password = Zeroizing::new(password);

    // Alasan kegagalan koneksi cloud, disimpan supaya pesan error terakhir bisa
    // menyebut penyebab sebenarnya. Dulu alasan ini dibuang, sehingga perangkat
    // yang kredensialnya menunjuk database Turso terhapus hanya melaporkan
    // "wajib login online minimal satu kali" — pesan yang membuat pengguna
    // mengira internetnya mati padahal internetnya aktif.
    let mut cloud_failure: Option<String> = None;

    // 1. Coba login online via Turso jika Turso Client tersedia
    if let Ok(turso) = state.get_turso_client() {
        // Mode Database Lokal tidak punya jaringan yang bisa gagal. Kegagalan di
        // sana berarti berkasnya bermasalah, dan menyamarkannya sebagai "cloud
        // tidak terjangkau" akan meneruskan login ke fallback offline — jalur
        // yang hanya memeriksa username + password.
        let backend_is_local = turso.is_local();
        match turso
            .authenticate_operator(&identifier, &password, totp_code.as_deref())
            .await
        {
            Ok(operator) => {
                storage::clear_login_failures(&state.data_dir, &identifier)?;
                let provisioned = secrets::provision(&state, operator.clone(), &password);
                let (offline_ready, offline_valid_until, mut message): (
                    bool,
                    Option<i64>,
                    String,
                ) = match provisioned {
                    Ok(credential) => (
                        true,
                        Some(credential.offline_valid_until),
                        "Login online database cloud berhasil. Akses offline perangkat berhasil diperbarui.".into(),
                    ),
                    Err(_) => (
                        false,
                        None,
                        "Login online berhasil, tetapi penyimpanan offline belum dapat diperbarui.".into(),
                    ),
                };

                if operator
                    .permissions
                    .iter()
                    .any(|permission| permission == "sync.view")
                {
                    match sync::synchronize(&state).await {
                        Ok(_) => {
                            message.push_str(" Data operasional lokal berhasil disinkronkan.");
                        }
                        Err(err) => {
                            eprintln!("[desktop_login] Sinkronisasi data cloud gagal: {:?}", err);
                        }
                    }
                }

                storage::audit(
                    &state.data_dir,
                    Some(operator.id),
                    "login-online-turso-success",
                    None,
                );

                *state.session.lock().map_err(|_| CommandError::internal())? =
                    Some(DesktopSession {
                        operator: operator.clone(),
                        mode: SessionMode::Online,
                        license: license_grant,
                    });

                return Ok(DesktopLoginResult {
                    sukses: true,
                    pesan: message,
                    operator,
                    mode: SessionMode::Online,
                    offline_ready,
                    offline_valid_until,
                });
            }
            Err(err) if err.code == "LOGIN_REJECTED" => {
                storage::audit(
                    &state.data_dir,
                    None,
                    "login-online-rejected",
                    Some(&err.code),
                );
                reject_login(&state, &identifier)?;
                // T-27: bila cloud memastikan akunnya nonaktif atau sudah
                // tidak ada, login offline-nya di perangkat ini ikut dihapus.
                // Password salah saja tidak menghapusnya.
                if let Some(operator_id) = secrets::offline_operator_id(&state, &identifier) {
                    if let Ok(None) = turso.reload_operator(operator_id).await {
                        let _ = secrets::lupakan_offline_operator(&state, operator_id);
                    }
                }
                return Err(err);
            }
            // Kegagalan 2FA BUKAN "cloud tidak terjangkau". Tanpa lengan ini
            // ketiga kode di bawah jatuh ke lengan Err umum, yang meneruskan
            // login ke fallback offline — dan fallback itu hanya memeriksa
            // username + password, sehingga verifikasi dua langkah terlewati
            // seluruhnya pada perangkat yang punya cache offline.
            Err(err)
                if matches!(
                    err.code,
                    "TOTP_REQUIRED" | "TOTP_INVALID" | "TOTP_ENROLLMENT_REQUIRED"
                ) =>
            {
                storage::audit(&state.data_dir, None, "login-online-totp", Some(&err.code));
                // Hanya kode yang SALAH yang dihitung sebagai percobaan gagal.
                // "Belum mengirim kode" adalah langkah normal alur login, dan
                // menghitungnya akan mengunci akun yang justru patuh memakai 2FA.
                if err.code == "TOTP_INVALID" {
                    reject_login(&state, &identifier)?;
                }
                return Err(err);
            }
            Err(err) => {
                storage::audit(
                    &state.data_dir,
                    None,
                    "login-online-turso-unavailable",
                    Some(&err.code),
                );
                // Tidak ada "offline" yang masuk akal pada berkas lokal:
                // laporkan kerusakannya apa adanya, jangan diam-diam turun ke
                // jalur yang lebih lemah.
                if backend_is_local {
                    return Err(err);
                }
                // Koneksi network Turso gagal, lanjut ke fallback di bawah
                cloud_failure = Some(err.message);
            }
        }
    }

    // 2. Fallback offline credential snapshot
    let credential = match secrets::load_offline(&state, &identifier, &password) {
        Ok(credential) => credential,
        Err(error) => {
            if matches!(
                error.code,
                "OFFLINE_CREDENTIAL_INVALID" | "OFFLINE_SNAPSHOT_INVALID"
            ) {
                reject_login(&state, &identifier)?;
            }
            // Perangkat belum punya snapshot offline DAN database cloud memang
            // tidak menjawab: yang salah adalah konfigurasi database, bukan
            // koneksi internet pengguna. Sebutkan penyebab aslinya.
            if error.code == "OFFLINE_NOT_PROVISIONED" {
                if let Some(reason) = cloud_failure {
                    return Err(CommandError::new(
                        "TURSO_UNREACHABLE",
                        format!(
                            "Database cloud ({}) tidak dapat dihubungi, sehingga login pertama pada perangkat ini belum bisa dilakukan. Penyebab: {} Periksa kembali URL dan Auth Token database pada layar konfigurasi database.",
                            state.server_origin(),
                            reason,
                        ),
                    ));
                }
            }
            return Err(error);
        }
    };
    // Gerbang 2FA untuk jalur offline. Sampai di sini password sudah terbukti
    // benar terhadap vault — sama seperti pada jalur online, gerbang 2FA berdiri
    // SETELAH password, supaya layar login tidak bisa dipakai memetakan akun
    // mana yang memakai verifikasi dua langkah.
    // Personil akun ini sudah nonaktif: jalur offline tidak boleh menjadi
    // cara melewati penolakan login online.
    tolak_personil_nonaktif(&state, &credential.operator)?;
    if let Err(error) = assert_offline_login_allowed(&credential.operator) {
        storage::audit(
            &state.data_dir,
            Some(credential.operator.id),
            "login-offline-blocked-totp",
            Some(&error.code),
        );
        return Err(error);
    }

    storage::clear_login_failures(&state.data_dir, &identifier)?;
    storage::audit(
        &state.data_dir,
        Some(credential.operator.id),
        "login-offline-success",
        None,
    );
    *state.session.lock().map_err(|_| CommandError::internal())? = Some(DesktopSession {
        operator: credential.operator.clone(),
        mode: SessionMode::Offline,
        license: license_grant,
    });
    Ok(DesktopLoginResult {
        sukses: true,
        pesan: "Database cloud tidak terjangkau. Login memakai snapshot offline tervalidasi."
            .into(),
        operator: credential.operator,
        mode: SessionMode::Offline,
        offline_ready: true,
        offline_valid_until: Some(credential.offline_valid_until),
    })
}

#[tauri::command]
pub async fn desktop_logout(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    akses_publik("logout tanpa sesi tetap sah dan tidak berbuat apa pun");
    let previous = state
        .session
        .lock()
        .map_err(|_| CommandError::internal())?
        .take();
    if let Some(session) = previous {
        storage::audit(&state.data_dir, Some(session.operator.id), "logout", None);
    }
    Ok(())
}

/// Riwayat "Lupa Password".
///
/// Berbeda dengan command `desktop_password_reset_*` yang sengaja terbuka tanpa
/// sesi, membaca dan menghapus riwayat butuh izin: setiap baris menyimpan foto
/// wajah pemohon.
/// Setujui permintaan pemulihan password, lalu serahkan kodenya sekali.
///
/// Berbeda dari lima langkah `desktop_password_reset_*` lain yang sengaja
/// terbuka tanpa sesi, langkah ini menuntut izin: yang terjadi di sini adalah
/// menyerahkan kendali sebuah akun kepada orang yang berdiri di depan layar,
/// setelah peninjau melihat foto wajahnya.
#[tauri::command]
pub async fn desktop_password_reset_approve(
    state: State<'_, DesktopState>,
    request_id: String,
) -> Result<Value, CommandError> {
    let actor = require_permission(&state, "password_reset.approve")?;
    let hasil = state
        .get_turso_client()?
        .password_reset_approve(actor.id, actor.is_superadmin, request_id.trim())
        .await?;
    storage::audit(
        &state.data_dir,
        Some(actor.id),
        "password-reset-approved",
        Some(request_id.trim()),
    );
    Ok(hasil)
}

/// Jalur penyerahan token pemulihan yang berlaku pada instalasi ini.
///
/// Dibaca layar "Lupa Password" supaya pesannya benar sejak awal: menjanjikan
/// email pada pemasangan yang tidak punya jaringan hanya membuat pengguna
/// menunggu sesuatu yang tidak akan pernah datang.
/// Masuk kembali memakai kode pemulihan, lalu setel password baru.
///
/// Sengaja TANPA sesi, sama seperti lima langkah `desktop_password_reset_*`
/// lainnya: yang memakainya justru orang yang sedang terkunci di luar. Yang
/// menjaganya adalah kode sekali pakai itu sendiri — disimpan sebagai hash,
/// dihapus begitu dipakai.
#[tauri::command]
pub async fn desktop_password_recovery_with_code(
    state: State<'_, DesktopState>,
    identifier: String,
    code: String,
    new_password: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password dengan kode pemulihan");
    ensure_login_not_locked(&state, identifier.trim())?;
    let hasil = state
        .get_turso_client()?
        .password_recovery_with_code(&identifier, &code, &new_password)
        .await;
    match hasil {
        Ok(value) => {
            storage::clear_login_failures(&state.data_dir, identifier.trim())?;
            storage::audit(&state.data_dir, None, "password-recovery-code-used", None);
            Ok(value)
        }
        Err(error) => {
            // Kode yang salah dihitung sebagai percobaan gagal: tanpa itu,
            // daftar kode 8 karakter bisa ditebak dengan mencoba terus-menerus.
            if error.code == "RECOVERY_REJECTED" {
                reject_login(&state, identifier.trim())?;
            }
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn desktop_password_reset_route(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: jalur penyerahan token");
    let route = state.get_turso_client()?.password_reset_route().await?;
    Ok(json!({ "route": route }))
}

#[tauri::command]
pub async fn desktop_list_password_reset_history(
    state: State<'_, DesktopState>,
    status: Option<String>,
    search: Option<String>,
    limit: Option<i64>,
) -> Result<Value, CommandError> {
    require_permission(&state, "password_reset.view")?;
    state
        .get_turso_client()?
        .list_password_reset_history(
            status.as_deref().unwrap_or("SEMUA"),
            search.as_deref().unwrap_or(""),
            limit.unwrap_or(100),
        )
        .await
}

#[tauri::command]
pub async fn desktop_get_password_reset_photo(
    state: State<'_, DesktopState>,
    request_id: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "password_reset.view")?;
    state
        .get_turso_client()?
        .get_password_reset_photo(&request_id)
        .await
}

#[tauri::command]
pub async fn desktop_delete_password_reset_history(
    state: State<'_, DesktopState>,
    request_id: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "password_reset.delete")?;
    state
        .get_turso_client()?
        .delete_password_reset_history(&request_id)
        .await
}

#[tauri::command]
pub async fn desktop_purge_password_reset_history(
    state: State<'_, DesktopState>,
    older_than_days: i64,
) -> Result<Value, CommandError> {
    require_permission(&state, "password_reset.delete")?;
    state
        .get_turso_client()?
        .purge_password_reset_history(older_than_days)
        .await
}

/// Perintah alur "Lupa Password".

///
/// Sengaja TIDAK memakai `require_permission`: pemohon justru sedang terkunci
/// di luar akunnya sendiri, jadi tidak ada sesi yang bisa diperiksa. Penjaganya
/// adalah verifikasi wajah, urutan tantangan acak yang hanya diketahui
/// database, umur token yang pendek, dan penyerahan link lewat email pemilik
/// akun — bukan sesi.
#[tauri::command]
pub async fn desktop_password_reset_lookup(
    state: State<'_, DesktopState>,
    identifier: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: cari akun");
    state.get_turso_client()?.password_reset_lookup(&identifier).await
}

#[tauri::command]
pub async fn desktop_password_reset_confirm(
    state: State<'_, DesktopState>,
    identifier: String,
    confirmation: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: konfirmasi identitas");
    state
        .get_turso_client()?
        .password_reset_confirm(&identifier, &confirmation)
        .await
}

#[tauri::command]
pub async fn desktop_password_reset_swap_challenge(
    state: State<'_, DesktopState>,
    request_id: String,
    challenge_token: String,
    step_index: i64,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: tantangan acak");
    state
        .get_turso_client()?
        .password_reset_swap_challenge(&request_id, &challenge_token, step_index)
        .await
}

#[tauri::command]
pub async fn desktop_password_reset_verify(
    state: State<'_, DesktopState>,
    request_id: String,
    challenge_token: String,
    verdict: Value,
    photo_base64: String,
    photo_mime: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: verifikasi foto");
    state
        .get_turso_client()?
        .password_reset_verify(
            &request_id,
            &challenge_token,
            &verdict,
            &photo_base64,
            &photo_mime,
        )
        .await
}

#[tauri::command]
pub async fn desktop_password_reset_inspect(
    state: State<'_, DesktopState>,
    token: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: periksa token sekali pakai");
    state.get_turso_client()?.password_reset_inspect(&token).await
}

#[tauri::command]
pub async fn desktop_password_reset_complete(
    state: State<'_, DesktopState>,
    token: String,
    password: String,
) -> Result<Value, CommandError> {
    akses_publik("lupa password: token sekali pakai 30 menit");
    let password = Zeroizing::new(password);
    state
        .get_turso_client()?
        .password_reset_complete(&token, &password)
        .await
}

#[tauri::command]
pub async fn desktop_send_test_mail(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let actor = require_permission(&state, "settings.manage")?;
    state.get_turso_client()?.send_test_mail(actor.id).await
}

#[tauri::command]
pub async fn desktop_get_mail_config(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "settings.manage")?;
    state.get_turso_client()?.get_mail_config().await
}

#[tauri::command]
pub async fn desktop_save_mail_config(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let actor = require_permission(&state, "settings.manage")?;
    state
        .get_turso_client()?
        .save_mail_config(&draft, &actor.kode_operator)
        .await
}

/// Konfigurasi notifikasi Telegram memegang token bot: hanya Superadmin.
fn require_telegram_admin(state: &DesktopState) -> Result<(), CommandError> {
    let operator = require_permission(state, "settings.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan notifikasi Telegram hanya dapat diakses Superadmin.",
        ));
    }
    Ok(())
}

/// Konfigurasi notifikasi Telegram (cloud-only); token tidak pernah dikembalikan.
#[tauri::command]
pub async fn desktop_get_telegram_config(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_telegram_admin(&state)?;
    let turso = state.get_turso_client()?;
    super::telegram::get_config(&turso).await
}

/// Simpan konfigurasi Telegram. Draft berbentuk `TelegramConfigDraft`.
#[tauri::command]
pub async fn desktop_save_telegram_config(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_telegram_admin(&state)?;
    let turso = state.get_turso_client()?;
    super::telegram::save_config(&turso, &draft).await
}

/// Grup yang terlihat bot dalam 24 jam terakhir. `botToken` kosong = token tersimpan.
#[tauri::command]
pub async fn desktop_find_telegram_groups(
    state: State<'_, DesktopState>,
    bot_token: String,
) -> Result<Value, CommandError> {
    require_telegram_admin(&state)?;
    let turso = state.get_turso_client()?;
    super::telegram::find_groups(&turso, &state.http, &bot_token).await
}

/// Kirim pesan uji ke satu grup. `input` = `{ bidang, chatId, botToken }`.
#[tauri::command]
pub async fn desktop_send_telegram_test(
    state: State<'_, DesktopState>,
    input: Value,
) -> Result<Value, CommandError> {
    require_telegram_admin(&state)?;
    let turso = state.get_turso_client()?;
    super::telegram::send_test(&turso, &state.http, &input).await
}

/// Satu siklus pengirim Telegram, dipanggil `AutoTelegramRunner` dari setiap
/// sesi yang login: isi dan tujuan pesan sepenuhnya diatur Superadmin.
#[tauri::command]
pub async fn desktop_drain_telegram(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_session(&state)?;
    let client_id = super::sync::ensure_client_id(&state)?;
    let turso = state.get_turso_client()?;
    super::telegram::drain(&turso, &state.http, &client_id).await
}

/// Pengelolaan verifikasi dua langkah.
///
/// `status`, `begin`, `confirm`, dan `disable` selalu bekerja pada akun
/// PEMANGGIL — id operatornya diambil dari sesi, tidak pernah dari argumen.
/// Tanpa aturan itu, siapa pun yang punya sesi bisa mematikan 2FA milik orang
/// lain hanya dengan menebak id.
#[tauri::command]
pub async fn desktop_get_two_factor_status(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let actor = require_session(&state)?;
    state
        .get_turso_client()?
        .get_two_factor_status(actor.id)
        .await
}

/// Terbitkan ulang kode pemulihan password untuk akun yang sedang login.
///
/// SENGAJA hanya untuk akun sendiri, diambil dari sesi — bukan dari id yang
/// dikirim pemanggil. Mencetak kode bagi akun orang lain berarti membuat kunci
/// cadangan ke akun itu, dan itu jalur pengambilalihan yang senyap: pemiliknya
/// tidak akan pernah tahu kuncinya pernah dibuat.
///
/// Akun Superadmin baru yang dibuat lewat Master Operator belum punya kode apa
/// pun sampai pemiliknya menerbitkannya sendiri dari sini.
#[tauri::command]
pub async fn desktop_issue_recovery_codes(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let actor = require_session(&state)?;
    let codes = state
        .get_turso_client()?
        .issue_password_recovery_codes(actor.id)
        .await?;
    storage::audit(
        &state.data_dir,
        Some(actor.id),
        "password-recovery-codes-reissued",
        None,
    );
    Ok(json!({ "codes": codes }))
}

#[tauri::command]
pub async fn desktop_begin_two_factor_setup(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let actor = require_session(&state)?;
    state
        .get_turso_client()?
        .begin_two_factor_setup(actor.id)
        .await
}

#[tauri::command]
pub async fn desktop_confirm_two_factor_setup(
    state: State<'_, DesktopState>,
    code: String,
) -> Result<Value, CommandError> {
    let actor = require_session(&state)?;
    state
        .get_turso_client()?
        .confirm_two_factor_setup(actor.id, &code)
        .await
}

#[tauri::command]
pub async fn desktop_disable_two_factor(
    state: State<'_, DesktopState>,
    code: String,
) -> Result<Value, CommandError> {
    let actor = require_session(&state)?;
    state
        .get_turso_client()?
        .disable_two_factor(actor.id, true, &code)
        .await
}

/// Mematikan 2FA operator lain — untuk operator yang kehilangan ponselnya.
/// Dijaga izin `two_factor.reset` yang masuk daftar mutasi sensitif.
#[tauri::command]
pub async fn desktop_admin_disable_two_factor(
    state: State<'_, DesktopState>,
    operator_id: i64,
) -> Result<Value, CommandError> {
    require_permission(&state, "two_factor.reset")?;
    state
        .get_turso_client()?
        .disable_two_factor(operator_id, false, "")
        .await
}

#[tauri::command]
pub async fn desktop_get_master_operators(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "operators.view")?;
    wajib_superadmin(&operator)?;
    state.get_turso_client()?.get_master_operators().await
}

#[tauri::command]
pub async fn desktop_create_operator(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "operators.manage")?;
    wajib_superadmin(&operator)?;
    state.get_turso_client()?.create_operator(&draft).await
}

#[tauri::command]
pub async fn desktop_update_operator(
    state: State<'_, DesktopState>,
    operator_id: i64,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "operators.manage")?;
    wajib_superadmin(&operator)?;
    state
        .get_turso_client()?
        .update_operator(operator_id, &draft)
        .await
}

#[tauri::command]
pub async fn desktop_delete_operator(
    state: State<'_, DesktopState>,
    operator_id: i64,
) -> Result<Value, CommandError> {
    let actor = require_permission(&state, "operators.manage")?;
    wajib_superadmin(&actor)?;
    state
        .get_turso_client()?
        .delete_operator(actor.id, operator_id)
        .await
}

#[tauri::command]
pub async fn desktop_get_roles(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "roles.view")?;
    state.get_turso_client()?.get_roles().await
}

#[tauri::command]
pub async fn desktop_create_role(
    state: State<'_, DesktopState>,
    draft: Value,
    permission_keys: Vec<String>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "roles.manage")?;
    wajib_superadmin(&operator)?;
    let mut full_draft = draft;
    full_draft["permissions"] = json!(permission_keys);
    state.get_turso_client()?.create_role(&full_draft).await
}

#[tauri::command]
pub async fn desktop_update_role(
    state: State<'_, DesktopState>,
    role_id: i64,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "roles.manage")?;
    wajib_superadmin(&operator)?;
    state.get_turso_client()?.update_role(role_id, &draft).await
}

#[tauri::command]
pub async fn desktop_set_role_permissions(
    state: State<'_, DesktopState>,
    role_id: i64,
    permission_keys: Vec<String>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "roles.manage")?;
    wajib_superadmin(&operator)?;
    state
        .get_turso_client()?
        .set_role_permissions(role_id, &permission_keys)
        .await
}

#[tauri::command]
pub async fn desktop_delete_role(
    state: State<'_, DesktopState>,
    role_id: i64,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "roles.manage")?;
    wajib_superadmin(&operator)?;
    state.get_turso_client()?.delete_role(role_id).await
}

#[tauri::command]
pub fn desktop_get_employees(
    state: State<'_, DesktopState>,
    filter: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.view")?;
    operational::list_employees(&state, &filter)
}

#[tauri::command]
pub fn desktop_create_employee(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::create_employee(&state, &draft)
}

#[tauri::command]
pub fn desktop_import_employees(
    state: State<'_, DesktopState>,
    drafts: Vec<Value>,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::import_employees(&state, &drafts)
}

#[tauri::command]
pub fn desktop_update_employee(
    state: State<'_, DesktopState>,
    id_unik: String,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::update_employee(&state, &id_unik, &draft)
}

#[tauri::command]
pub fn desktop_set_employee_status(
    state: State<'_, DesktopState>,
    id_unik: String,
    status: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::set_employee_status(&state, &id_unik, &status)
}

/// Ganti token kartu satu personil (kartu hilang atau terfoto, T-08/T-16).
#[tauri::command]
pub fn desktop_rotate_employee_token(
    state: State<'_, DesktopState>,
    id_unik: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::rotate_employee_token(&state, &id_unik)
}

#[tauri::command]
pub fn desktop_generate_employee_tokens(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::generate_employee_tokens(&state)
}

/// Simpan foto personil untuk keperluan ID card dan profil.
#[tauri::command]
pub fn desktop_save_personnel_photo(
    state: State<'_, DesktopState>,
    id_unik: String,
    foto_base64: String,
    foto_mime: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::save_personnel_photo(&state, &id_unik, &foto_base64, &foto_mime)
}

/// Ambil foto personil, mencoba lokal terlebih dahulu lalu fallback ke cloud jika belum ada.
#[tauri::command]
pub async fn desktop_get_personnel_photo(
    state: State<'_, DesktopState>,
    id_unik: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.view")?;
    if let Some(photo) = operational::get_personnel_photo_local(&state, &id_unik)? {
        return Ok(photo);
    }

    if let Ok(turso) = state.get_turso_client() {
        if let Ok(cloud_photo) = turso.get_personnel_photo(&id_unik).await {
            if let (Some(mime), Some(b64)) = (
                cloud_photo.get("foto_mime").and_then(|v| v.as_str()),
                cloud_photo.get("foto_base64").and_then(|v| v.as_str()),
            ) {
                let updated_at = cloud_photo
                    .get("updated_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let _ = operational::cache_personnel_photo_local(
                    &state,
                    &id_unik,
                    mime,
                    b64,
                    updated_at,
                );
            }
            return Ok(cloud_photo);
        }
    }

    Ok(json!(null))
}

/// Hapus foto personil.
#[tauri::command]
pub fn desktop_delete_personnel_photo(
    state: State<'_, DesktopState>,
    id_unik: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::delete_personnel_photo(&state, &id_unik)
}

#[tauri::command]
pub fn desktop_get_shifts(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "shifts.view")?;
    operational::list_shifts(&state)
}

#[tauri::command]
pub fn desktop_create_shift(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "shifts.manage")?;
    operational::create_shift(&state, &draft)
}

#[tauri::command]
pub fn desktop_update_shift(
    state: State<'_, DesktopState>,
    shift_id: i64,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "shifts.manage")?;
    operational::update_shift(&state, shift_id, &draft)
}

#[tauri::command]
pub fn desktop_delete_shift(
    state: State<'_, DesktopState>,
    shift_id: i64,
) -> Result<Value, CommandError> {
    require_permission(&state, "shifts.manage")?;
    operational::delete_shift(&state, shift_id)
}

#[tauri::command]
pub async fn desktop_submit_qr_scan(
    state: State<'_, DesktopState>,
    input: Value,
) -> Result<Value, CommandError> {
    let result = {
        let operator = require_permission(&state, "scanner.use")?;
        // Kebijakan diambil dari sesi, bukan dari payload: terminal yang dikuasai
        // penyerang tidak boleh bisa mematikan kewajiban fotonya sendiri hanya
        // dengan tidak mengirimkan sakelarnya.
        let policy = scanner::ScanSecurityPolicy {
            require_photo: operator.require_scan_photo,
            require_ip_allowlist: operator.require_scan_ip_allowlist,
        };
        scanner::submit(&state, &input, &operator.kode_operator, policy)?
    };
    Ok(attach_personnel_photo(&state, &input, result).await)
}

/// Batas tunggu foto dari cloud saat scan. `desktop_get_personnel_photo`
/// memakai batas klien HTTP (60 detik), terlalu lama untuk antrean di gerbang.
const SCAN_PHOTO_CLOUD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Foto profil di kartu hasil scan, hanya bila token QR cocok dengan pemiliknya:
/// operator tidak bisa mengetik `id|asal` untuk melihat foto orang lain.
/// Pasangan `withPersonnelPhoto` di `attendance-processor.ts`. Scan sudah
/// tersimpan, jadi foto yang gagal dibaca tidak pernah membatalkannya.
async fn attach_personnel_photo(state: &DesktopState, input: &Value, mut result: Value) -> Value {
    let id_unik = result
        .get("idKaryawan")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if !matches!(scanner::qr_token_matches(state, input, &id_unik), Ok(true)) {
        return result;
    }
    let photo = match operational::get_personnel_photo_local(state, &id_unik) {
        Ok(Some(photo)) => photo,
        Ok(None) => {
            let Ok(client) = state.get_turso_client() else {
                return result;
            };
            let Ok(Ok(photo)) =
                tokio::time::timeout(SCAN_PHOTO_CLOUD_TIMEOUT, client.get_personnel_photo(&id_unik))
                    .await
            else {
                return result;
            };
            if let (Some(mime), Some(base64)) = (
                photo.get("foto_mime").and_then(Value::as_str),
                photo.get("foto_base64").and_then(Value::as_str),
            ) {
                let updated_at = photo
                    .get("updated_at")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let _ = operational::cache_personnel_photo_local(
                    state, &id_unik, mime, base64, updated_at,
                );
            }
            photo
        }
        Err(_) => return result,
    };
    let mime = photo.get("foto_mime").and_then(Value::as_str).unwrap_or("");
    let base64 = photo.get("foto_base64").and_then(Value::as_str).unwrap_or("");
    if matches!(mime, "image/jpeg" | "image/png" | "image/webp") && !base64.trim().is_empty() {
        result["fotoPersonil"] = json!(format!("data:{mime};base64,{base64}"));
    }
    result
}

/// Foto bukti absensi.
///
/// Dibaca langsung dari cloud, bukan dari SQLite lokal: foto sengaja TIDAK ikut
/// snapshot sync, jadi perangkat ini hanya menyimpan foto hasil scannya sendiri.
/// Meninjau bukti hanya berguna kalau yang terlihat adalah foto dari SEMUA
/// terminal.
#[tauri::command]
pub async fn desktop_list_attendance_photos(
    state: State<'_, DesktopState>,
    tanggal_mulai: Option<String>,
    tanggal_selesai: Option<String>,
    search: Option<String>,
    wajah_vonis: Option<String>,
    limit: Option<i64>,
) -> Result<Value, CommandError> {
    require_permission(&state, "attendance_photo.view")?;
    state
        .get_turso_client()?
        .list_attendance_photos(
            tanggal_mulai.as_deref().unwrap_or(""),
            tanggal_selesai.as_deref().unwrap_or(""),
            search.as_deref().unwrap_or(""),
            wajah_vonis.as_deref().unwrap_or(""),
            limit.unwrap_or(100),
        )
        .await
}

#[tauri::command]
pub async fn desktop_get_attendance_photo(
    state: State<'_, DesktopState>,
    photo_id: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "attendance_photo.view")?;
    state
        .get_turso_client()?
        .get_attendance_photo(&photo_id)
        .await
}

#[tauri::command]
pub async fn desktop_delete_attendance_photo(
    state: State<'_, DesktopState>,
    photo_id: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "attendance_photo.delete")?;
    let result = state
        .get_turso_client()?
        .delete_attendance_photo(&photo_id)
        .await?;
    // Salinan lokal ikut dihapus supaya perangkat yang mengambil fotonya tidak
    // tetap menyimpan bukti yang sudah dinyatakan dihapus.
    let connection = storage::database(&state.data_dir)?;
    let _ = connection.execute(
        "DELETE FROM absensi_foto WHERE id_foto = ?;",
        rusqlite::params![photo_id],
    );
    Ok(result)
}

#[tauri::command]
pub async fn desktop_purge_attendance_photos(
    state: State<'_, DesktopState>,
    older_than_days: i64,
) -> Result<Value, CommandError> {
    require_permission(&state, "attendance_photo.delete")?;
    let result = state
        .get_turso_client()?
        .purge_attendance_photos(older_than_days)
        .await?;
    let connection = storage::database(&state.data_dir)?;
    let _ = connection.execute(
        "DELETE FROM absensi_foto WHERE tanggal_kerja < date('now', ?);",
        rusqlite::params![format!("-{} day", older_than_days.max(0))],
    );
    Ok(result)
}

/// Status pendaftaran wajah seluruh personil, tanpa vektornya. Dibaca dari
/// SQLite lokal: `personil_wajah` ikut snapshot, jadi daftarnya ada offline.
#[tauri::command]
pub fn desktop_list_face_templates(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "face_template.view")?;
    face_match::list_templates(&state)
}

/// Daftarkan atau ganti wajah satu personil. Izin sensitif: wajah yang salah
/// di nama orang lain membuka jalan bagi kartu yang dipinjamkan.
#[tauri::command]
pub async fn desktop_save_face_template(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "face_template.manage")?;
    let result = face_match::save_template(&state, &operator.username, draft)?;
    let _ = sync::push_outbox(&state).await;
    Ok(result)
}

#[tauri::command]
pub async fn desktop_delete_face_template(
    state: State<'_, DesktopState>,
    id_unik: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "face_template.manage")?;
    let result = face_match::delete_template(&state, &id_unik)?;
    let _ = sync::push_outbox(&state).await;
    Ok(result)
}

/// Pengaturan keamanan absensi: sakelar induk fitur + daftar IP.
///
/// Membacanya hanya butuh sesi yang sah, bukan Superadmin: halaman scanner
/// perlu tahu apakah fitur fotonya hidup supaya bisa menahan scan pada saat
/// yang tepat. Daftar alamat IP-nya sendiri hanya dikembalikan untuk
/// Superadmin — itu bagian yang layak dirahasiakan dari operator biasa.
#[tauri::command]
pub fn desktop_get_scan_security(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    let operator = require_session(&state)?;
    operational::get_scan_security(
        &state,
        operator.is_superadmin,
        operator.require_scan_photo,
        operator.require_scan_ip_allowlist,
    )
}

/// Mengubahnya sama ketatnya dengan pengaturan geofencing di sebelahnya: salah
/// satu dari keduanya bisa mengunci seluruh terminal di luar, jadi Superadmin.
#[tauri::command]
pub async fn desktop_update_scan_security(
    state: State<'_, DesktopState>,
    payload: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan keamanan absensi hanya dapat diubah Superadmin.",
        ));
    }
    let data = payload.get("data").cloned().unwrap_or(payload);
    let result = operational::save_scan_security(&state, &data)?;
    let _ = sync::push_outbox(&state).await;
    Ok(result)
}



#[tauri::command]
pub fn desktop_get_corrections(
    state: State<'_, DesktopState>,
    filter: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "corrections.view")?;
    administration::list_corrections(&state, &filter)
}

#[tauri::command]
pub fn desktop_create_correction(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "corrections.manage")?;
    administration::create_correction(&state, &draft, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_get_backups(
    state: State<'_, DesktopState>,
    filter: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "backups.view")?;
    administration::list_backups(&state, &filter)
}

#[tauri::command]
pub fn desktop_create_backup(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "backups.manage")?;
    administration::create_backup(&state, &draft, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_cancel_backup(
    state: State<'_, DesktopState>,
    id_backup: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "backups.manage")?;
    administration::cancel_backup(&state, &id_backup, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_delete_backup(
    state: State<'_, DesktopState>,
    id_backup: String,
) -> Result<Value, CommandError> {
    // Sama dengan Web: kelola backup DAN izin hapus sensitif.
    require_permission(&state, "backups.manage")?;
    let operator = require_permission(&state, "operational.delete")?;
    administration::delete_backup(&state, &id_backup, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_delete_correction(
    state: State<'_, DesktopState>,
    id_referensi: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "operational.delete")?;
    administration::delete_correction(&state, &id_referensi, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_update_attendance(
    state: State<'_, DesktopState>,
    id_sesi: String,
    patch: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "history.edit")?;
    administration::update_attendance(&state, &id_sesi, &patch, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_delete_attendance(
    state: State<'_, DesktopState>,
    id_sesi: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "history.delete")?;
    administration::delete_attendance(&state, &id_sesi, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_delete_log_scan(
    state: State<'_, DesktopState>,
    id_log: i64,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "history.delete")?;
    administration::delete_log_scan(&state, id_log, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_delete_import_offline(
    state: State<'_, DesktopState>,
    event_key: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "operational.delete")?;
    administration::delete_import_offline(&state, &event_key, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_get_imports(
    state: State<'_, DesktopState>,
    filter: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "corrections.view")?;
    administration::list_imports(&state, &filter)
}

#[tauri::command]
pub fn desktop_import_offline(
    state: State<'_, DesktopState>,
    rows: Vec<Value>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "corrections.manage")?;
    administration::import_offline(&state, &rows, &operator.kode_operator)
}

#[tauri::command]
pub fn desktop_get_dashboard_data(
    state: State<'_, DesktopState>,
    kind: String,
    filter: Value,
) -> Result<Value, CommandError> {
    if kind == "scan-history" {
        require_permission(&state, "home.view")?;
    } else {
        require_permission(&state, "dashboard.view")?;
    }
    if kind == "attendance-report" {
        require_permission(&state, "dashboard.export")?;
    }
    administration::dashboard_data(&state, &kind, &filter)
}

#[tauri::command]
pub fn desktop_get_id_cards(
    state: State<'_, DesktopState>,
    filter: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::list_id_cards(&state, &filter)
}

#[tauri::command]
pub fn desktop_update_id_card(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::update_id_card(&state, &draft)
}

#[tauri::command]
pub fn desktop_get_geofence_settings(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "branding.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan geofencing hanya dapat diakses Superadmin.",
        ));
    }
    operational::get_geofence_settings(&state)
}

#[tauri::command]
pub async fn desktop_update_geofence_settings(
    state: State<'_, DesktopState>,
    settings: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "branding.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan geofencing hanya dapat diakses Superadmin.",
        ));
    }
    let data = settings.get("data").cloned().unwrap_or(settings);
    operational::save_geofence_settings(&state, &data)?;
    let _ = sync::push_outbox(&state).await;
    Ok(data)
}

#[tauri::command]
pub fn desktop_get_scanner_settings(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "branding.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan keamanan scanner hanya dapat diakses Superadmin.",
        ));
    }
    operational::get_scanner_settings(&state)
}

#[tauri::command]
pub async fn desktop_update_scanner_settings(
    state: State<'_, DesktopState>,
    settings: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "branding.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Pengaturan keamanan scanner hanya dapat diakses Superadmin.",
        ));
    }
    let data = settings.get("data").cloned().unwrap_or(settings);
    operational::save_scanner_settings(&state, &data)?;
    let _ = sync::push_outbox(&state).await;
    Ok(data)
}

#[tauri::command]
pub fn desktop_get_app_display_name(state: State<'_, DesktopState>) -> Result<String, CommandError> {
    akses_publik("nama aplikasi tampil di layar login");
    operational::get_app_display_name(&state)
}

/// Menyamakan judul jendela dengan nama aplikasi yang diatur customer.
///
/// Judul pada `tauri.conf.json` hanya nilai awal yang dipanggang saat build,
/// jadi tanpa ini nama baru tidak akan pernah terlihat di bilah judul tanpa
/// build ulang. Kegagalannya sengaja diabaikan: nama merek yang tidak terbaca
/// tidak boleh menggagalkan startup, dan pada Mobile memang tidak ada jendela
/// berjudul yang bisa diubah.
pub fn apply_window_title(app: &AppHandle, state: &DesktopState) {
    let Ok(name) = operational::get_app_display_name(state) else {
        return;
    };
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_title(&name);
    }
}

#[tauri::command]
pub async fn desktop_update_app_display_name(
    app: AppHandle,
    state: State<'_, DesktopState>,
    name: String,
) -> Result<String, CommandError> {
    require_permission(&state, "settings.manage")?;
    let saved = operational::save_app_display_name(&state, &name)?;
    apply_window_title(&app, &state);
    let _ = sync::push_outbox(&state).await;
    Ok(saved)
}

#[tauri::command]
pub fn desktop_get_sync_status(
    state: State<'_, DesktopState>,
) -> Result<DesktopSyncStatus, CommandError> {
    require_permission(&state, "sync.view")?;
    sync::status(&state)
}

#[tauri::command]
pub async fn desktop_sync_now(
    state: State<'_, DesktopState>,
) -> Result<DesktopSyncStatus, CommandError> {
    // Pesan dibuat spesifik: role tanpa `sync.view` membuat auto-sync berhenti
    // total, dan gejalanya di lapangan hanya "data tidak masuk" tanpa petunjuk.
    require_permission(&state, "sync.view").map_err(|error| {
        if error.code == "DESKTOP_ACCESS_DENIED" {
            CommandError::new(
                "DESKTOP_ACCESS_DENIED",
                "Role akun ini tidak memiliki permission 'sync.view', sehingga sinkronisasi otomatis tidak dapat berjalan. Tambahkan permission tersebut pada role di menu Master Operator.",
            )
        } else {
            error
        }
    })?;
    // Tanpa database, `synchronize` menjawab TURSO_NOT_CONFIGURED dan outbox
    // tetap `pending` sampai perangkat dihubungkan ke database.
    sync::synchronize(&state).await
}

#[tauri::command]
pub fn desktop_get_sync_conflicts(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "sync.view")?;
    sync::conflicts(&state)
}

#[tauri::command]
pub async fn desktop_retry_failed_sync(
    state: State<'_, DesktopState>,
    event_id: Option<String>,
) -> Result<DesktopSyncStatus, CommandError> {
    require_permission(&state, "sync.retry")?;
    sync::retry_failed(&state, event_id.as_deref())?;
    desktop_sync_now(state).await
}

#[tauri::command]
pub async fn desktop_resolve_sync_conflicts(
    state: State<'_, DesktopState>,
    event_id: Option<String>,
) -> Result<DesktopSyncStatus, CommandError> {
    require_permission(&state, "sync.retry")?;
    sync::resolve_conflicts(&state, event_id.as_deref())?;
    desktop_sync_now(state).await
}

#[tauri::command]
pub async fn desktop_resolve_sync_conflicts_local(
    state: State<'_, DesktopState>,
    event_id: Option<String>,
) -> Result<DesktopSyncStatus, CommandError> {
    require_permission(&state, "sync.retry")?;
    sync::resolve_conflicts_local(&state, event_id.as_deref())?;
    desktop_sync_now(state).await
}

#[tauri::command]
pub fn desktop_clear_failed_sync(
    state: State<'_, DesktopState>,
    event_id: Option<String>,
) -> Result<DesktopSyncStatus, CommandError> {
    require_permission(&state, "sync.retry")?;
    sync::clear_failed(&state, event_id.as_deref())?;
    desktop_get_sync_status(state)
}

/// Keluarkan seluruh isi database lokal ke satu berkas cadangan.
///
/// Frasa sandi kosong menghasilkan berkas SQLite polos. Itu sah — berguna untuk
/// diagnosa karena bisa dibuka di DB Browser — tetapi berkasnya memuat hash
/// password, rahasia TOTP, dan foto absensi, sehingga UI WAJIB memperingatkan
/// pengguna sebelum memilihnya.
#[tauri::command]
pub fn desktop_export_database(
    state: State<'_, DesktopState>,
    passphrase: Option<String>,
) -> Result<portability::ExportReport, CommandError> {
    let operator = require_permission(&state, "database_backup.export")?;
    // Role lama bisa masih memegang izin ini dari sebelum ia khusus Superadmin.
    wajib_superadmin(&operator)?;
    let report = portability::export_database(&state, passphrase.as_deref())?;
    storage::audit(
        &state.data_dir,
        Some(operator.id),
        if report.encrypted {
            "database-export-encrypted"
        } else {
            "database-export-plaintext"
        },
        Some(&report.file_name),
    );
    Ok(report)
}

/// Ganti isi database lokal dengan isi berkas cadangan.
///
/// Ini MENIMPA seluruh data perangkat, bukan menggabungkannya — karena itu
/// izinnya masuk `SENSITIVE_MUTATION_PERMISSIONS`. Berkas lama tetap disimpan
/// berdampingan oleh `portability::import_database`, sehingga salah pilih
/// berkas masih bisa dibatalkan secara manual.
#[tauri::command]
pub fn desktop_import_database(
    state: State<'_, DesktopState>,
    source_path: String,
    passphrase: Option<String>,
) -> Result<portability::ImportReport, CommandError> {
    let operator = require_permission(&state, "database_backup.restore")?;
    tolak_pemulihan_bukan_superadmin(&operator)?;
    let report = portability::import_database(
        &state,
        std::path::Path::new(source_path.trim()),
        passphrase.as_deref(),
    )?;
    storage::audit(
        &state.data_dir,
        Some(operator.id),
        "database-restore",
        Some(&format!("schema v{}", report.schema_version)),
    );
    Ok(report)
}

/// Pulihkan dari berkas yang dipilih lewat `<input type="file">`.
///
/// Android tidak pernah menyerahkan path sebenarnya kepada halaman web, jadi
/// tanpa jalur ini pemulihan mustahil dilakukan di Mobile. Validasinya sama
/// persis dengan jalur berbasis path — datangnya berkas dari pemilih berkas
/// bukan alasan untuk melonggarkan pemeriksaan apa pun.
#[tauri::command]
pub fn desktop_import_database_bytes(
    state: State<'_, DesktopState>,
    file_name: String,
    base64_data: String,
    passphrase: Option<String>,
) -> Result<portability::ImportReport, CommandError> {
    let operator = require_permission(&state, "database_backup.restore")?;
    tolak_pemulihan_bukan_superadmin(&operator)?;
    let payload = BASE64_STANDARD
        .decode(base64_data.trim())
        .map_err(|_| CommandError::new("BACKUP_CORRUPT", "Isi berkas cadangan tidak dapat dibaca."))?;
    let report = portability::import_database_bytes(
        &state,
        &payload,
        file_name.trim(),
        passphrase.as_deref(),
    )?;
    storage::audit(
        &state.data_dir,
        Some(operator.id),
        "database-restore-upload",
        Some(&format!("schema v{}", report.schema_version)),
    );
    Ok(report)
}

/// Lokasi folder data aplikasi, untuk ditampilkan di layar Cadangan.
///
/// Pada Desktop pengguna bisa membukanya sendiri di file explorer dan menyalin
/// berkasnya secara manual — asalkan aplikasi ditutup lebih dulu. Pada Android
/// folder ini privat dan tidak terjangkau, sehingga UI mengarahkan penggunanya
/// ke tombol Bagikan.
#[tauri::command]
pub fn desktop_get_data_folder(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "database_backup.export")?;
    Ok(json!({
        "dataDir": state.data_dir.to_string_lossy(),
        "hubPath": state.local_hub_path().to_string_lossy(),
    }))
}

#[tauri::command]
pub fn desktop_save_file(
    state: State<'_, DesktopState>,
    filename: String,
    base64_data: String,
) -> Result<Value, CommandError> {
    require_session(&state)?;
    operational::save_desktop_file(&filename, &base64_data)
}

#[tauri::command]
pub fn desktop_get_holidays(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.view")?;
    operational::list_holidays(&state)
}

#[tauri::command]
pub fn desktop_create_holiday(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::create_holiday(&state, &draft)
}

#[tauri::command]
pub fn desktop_update_holiday(
    state: State<'_, DesktopState>,
    holiday_id: i64,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::update_holiday(&state, holiday_id, &draft)
}

#[tauri::command]
pub fn desktop_delete_holiday(
    state: State<'_, DesktopState>,
    holiday_id: i64,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::delete_holiday(&state, holiday_id)
}

/// Whitelist Shift/Divisi hari libur.
///
/// Membacanya memakai izin `holidays.view` dan mengubahnya `holidays.manage`,
/// sama persis dengan hari liburnya sendiri: daftar ini adalah bagian dari
/// kebijakan hari libur, bukan kewenangan terpisah.
#[tauri::command]
pub fn desktop_get_holiday_whitelist(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.view")?;
    operational::list_holiday_whitelist(&state)
}

#[tauri::command]
pub fn desktop_create_holiday_whitelist(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::create_holiday_whitelist(&state, &draft)
}

#[tauri::command]
pub fn desktop_update_holiday_whitelist(
    state: State<'_, DesktopState>,
    whitelist_id: String,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::update_holiday_whitelist(&state, &whitelist_id, &draft)
}

#[tauri::command]
pub fn desktop_delete_holiday_whitelist(
    state: State<'_, DesktopState>,
    whitelist_id: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::delete_holiday_whitelist(&state, &whitelist_id)
}

#[tauri::command]
pub fn desktop_get_alfa_settings(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    // Paritas dengan `POST /api/settings/alfa` (query) di jalur Web.
    require_permission(&state, "home.view")?;
    operational::get_alfa_settings(&state)
}

#[tauri::command]
pub async fn desktop_save_alfa_settings(
    state: State<'_, DesktopState>,
    enabled: bool,
) -> Result<Value, CommandError> {
    require_permission(&state, "settings.manage")?;
    let res = operational::save_alfa_settings(&state, enabled)?;
    let _ = sync::push_outbox(&state).await;
    Ok(res)
}

#[tauri::command]
pub fn desktop_trigger_generate_alfa(
    state: State<'_, DesktopState>,
    simulated_time: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "alfa.trigger")?;
    operational::generate_alfa_harian(&state, simulated_time)
}

#[tauri::command]
pub fn desktop_get_attendance_audit(
    state: State<'_, DesktopState>,
    tanggal: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "attendance_audit.view")?;
    operational::get_attendance_audit(&state, tanggal)
}

/// Sengaja tanpa `require_permission`: nama dan logo tampil di layar login,
/// sebelum ada sesi. Jangan tambahkan kolom profil lain ke sini.
#[tauri::command]
pub fn desktop_get_company_branding(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    akses_publik("branding tampil di layar login");
    operational::get_company_branding(&state)
}

#[tauri::command]
pub fn desktop_get_company_profile(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "settings.manage")?;
    operational::get_company_profile(&state)
}

#[tauri::command]
pub fn desktop_update_company_profile(
    state: State<'_, DesktopState>,
    profile: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "settings.manage")?;
    operational::update_company_profile(&state, &profile)
}

#[tauri::command]
pub fn desktop_get_id_card_template(
    state: State<'_, DesktopState>,
    id: Option<String>,
) -> Result<Value, CommandError> {
    // Paritas dengan `/api/id-cards/templates` di jalur Web.
    require_permission(&state, "employees.manage")?;
    operational::get_id_card_template(&state, id.as_deref().unwrap_or("default_template"))
}

#[tauri::command]
pub fn desktop_save_id_card_template(
    state: State<'_, DesktopState>,
    template: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.manage")?;
    operational::save_id_card_template(&state, &template)
}

#[tauri::command]
pub async fn desktop_force_resync_settings(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    // Perintah ini MENIMPA shift, profil instansi, template, hari libur, dan
    // pengaturan di cloud dengan salinan perangkat ini — mutasi global, bukan
    // "lihat status sync". Dulu dijaga `sync.view` sehingga pemegang izin
    // baca-saja bisa membangkitkan kembali data yang sudah dihapus perangkat lain.
    let operator = require_permission(&state, "settings.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Kirim ulang pengaturan lokal hanya dapat dilakukan Superadmin.",
        ));
    }
    // Tarik dulu: event di bawah dikirim tanpa revisi dasar (last-writer-wins),
    // jadi salinan lokal WAJIB sudah segar. Tanpa pull yang berhasil, snapshot
    // basi perangkat ini akan menimpa perubahan perangkat lain.
    sync::pull_snapshot(&state).await?;

    // Enqueue ulang pengaturan dari data lokal
    let enqueue_result = operational::force_enqueue_settings(&state)?;

    // Langsung sinkronisasi ke server
    let status = sync::synchronize(&state).await?;

    Ok(json!({
        "enqueue": enqueue_result,
        "status": status,
    }))
}

#[tauri::command]
pub fn desktop_get_turso_url(
    state: State<'_, DesktopState>,
) -> Result<Option<String>, CommandError> {
    let operator = require_permission(&state, "settings.view")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Informasi konfigurasi database cloud hanya dapat diakses Superadmin.",
        ));
    }
    Ok(state.turso_config().map(|c| c.database_url))
}

/// Ringkasan konfigurasi database aktif untuk halaman Pengaturan.
///
/// `desktop_get_turso_url` hanya mengembalikan URL, sehingga UI tidak punya cara
/// mengetahui provider mana yang aktif dan selalu menampilkan ulang formulir
/// dalam mode Turso — termasuk pada perangkat yang justru terhubung ke server
/// LAN. Auth Token tetap tidak pernah ikut keluar dari vault.
#[tauri::command]
pub fn desktop_get_database_config(
    state: State<'_, DesktopState>,
) -> Result<turso::DatabaseConfigView, CommandError> {
    let operator = require_permission(&state, "settings.view")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Informasi konfigurasi database hanya dapat diakses Superadmin.",
        ));
    }
    Ok(state
        .turso_config()
        .as_ref()
        .map(turso::DatabaseConfigView::from_config)
        .unwrap_or_else(turso::DatabaseConfigView::empty))
}

#[tauri::command]
pub async fn desktop_save_turso_config(
    state: State<'_, DesktopState>,
    database_url: String,
    auth_token: String,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
) -> Result<String, CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Hanya Superadmin yang berhak mengubah konfigurasi database cloud.",
        ));
    }
    // Provider yang tidak dikirim mewarisi pilihan tersimpan supaya klien lama
    // yang hanya mengirim url+token tidak diam-diam menurunkan konfigurasi
    // server sendiri menjadi Turso — yang akan langsung menolak alamat LAN-nya.
    let stored = state.turso_config();
    let provider = provider
        .or_else(|| stored.as_ref().map(|config| config.provider))
        .unwrap_or_default();
    let allow_insecure_transport = allow_insecure_transport
        .or_else(|| {
            stored
                .as_ref()
                .map(|config| config.allow_insecure_transport)
        })
        .unwrap_or(false);
    let origin = state.set_database_config(&turso::TursoConfig::new(
        database_url,
        auth_token,
        provider,
        allow_insecure_transport,
    ))?;
    let _ = sync::pull_snapshot(&state).await;
    Ok(origin)
}

#[tauri::command]
pub async fn desktop_test_turso_connection(
    state: State<'_, DesktopState>,
    database_url: Option<String>,
    auth_token: Option<String>,
    provider: Option<turso::DatabaseProvider>,
    allow_insecure_transport: Option<bool>,
) -> Result<turso::TursoConnectionStatus, CommandError> {
    let operator = require_permission(&state, "settings.view")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Tes koneksi database cloud hanya dapat dilakukan oleh Superadmin.",
        ));
    }

    let stored = state.turso_config();
    let config = if let Some(u) = database_url.as_ref().filter(|u| !u.trim().is_empty()) {
        let provider = provider
            .or_else(|| stored.as_ref().map(|config| config.provider))
            .unwrap_or_default();
        let allow_insecure_transport = allow_insecure_transport
            .or_else(|| {
                stored
                    .as_ref()
                    .map(|config| config.allow_insecure_transport)
            })
            .unwrap_or(false);
        // Perbandingan URL wajib ternormalisasi. Versi lama menyamakan string
        // mentah, jadi menekan "Tes Koneksi" setelah mengetik ulang URL yang sama
        // dengan ejaan berbeda mengirim token kosong dan selalu gagal.
        let auth_token = if let Some(t) = auth_token.as_ref().filter(|t| !t.trim().is_empty()) {
            t.trim().to_owned()
        } else {
            stored
                .as_ref()
                .filter(|config| config.matches_url(u))
                .map(|config| config.auth_token.clone())
                .unwrap_or_default()
        };

        turso::TursoConfig::new(
            u.trim().to_owned(),
            auth_token,
            provider,
            allow_insecure_transport,
        )
    } else if let Some(cfg) = stored {
        cfg
    } else {
        return Err(CommandError::new(
            "TURSO_NOT_CONFIGURED",
            "Database Cloud Turso belum dikonfigurasi.",
        ));
    };

    let client = match turso::TursoClient::from_config(&config, state.http.clone()) {
        Ok(c) => c,
        Err(e) => {
            return Ok(turso::TursoConnectionStatus {
                connected: false,
                url: config.database_url,
                latency_ms: None,
                error_message: Some(e.message),
            });
        }
    };

    match client.ping().await {
        Ok(latency_ms) => Ok(turso::TursoConnectionStatus {
            connected: true,
            url: client.base_url().to_string(),
            latency_ms: Some(latency_ms),
            error_message: None,
        }),
        Err(e) => Ok(turso::TursoConnectionStatus {
            connected: false,
            url: client.base_url().to_string(),
            latency_ms: None,
            error_message: Some(e.message),
        }),
    }
}

#[tauri::command]
pub fn desktop_clear_turso_config(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    if !operator.is_superadmin {
        return Err(CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Hanya Superadmin yang berhak mereset konfigurasi database cloud.",
        ));
    }
    perangkat::lupakan_database(&state)
}

/// Daftar perangkat yang pernah memakai database ini (temuan T-18). Superadmin.
#[tauri::command]
pub async fn desktop_list_devices(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    tolak_bukan_superadmin(&operator)?;
    perangkat::daftar(&state).await
}

/// Cabut perangkat: pada siklus sync berikutnya perangkat itu membuang sesi
/// dan token databasenya sendiri.
#[tauri::command]
pub async fn desktop_revoke_device(
    state: State<'_, DesktopState>,
    kode_perangkat: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    tolak_bukan_superadmin(&operator)?;
    perangkat::cabut(&state, &operator.username, &kode_perangkat, &alasan).await
}

/// Batalkan pencabutan. Perangkatnya tetap harus diisi ulang token database.
#[tauri::command]
pub async fn desktop_restore_device(
    state: State<'_, DesktopState>,
    kode_perangkat: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "settings.manage")?;
    tolak_bukan_superadmin(&operator)?;
    perangkat::pulihkan(&state, &kode_perangkat).await
}

/// T-55: pemulihan menimpa seluruh hub, termasuk operator dan role-nya.
/// Diperiksa di command juga karena role lama bisa masih memegang
/// `database_backup.restore` dari sebelum izin itu khusus Superadmin.
fn tolak_pemulihan_bukan_superadmin(operator: &OperatorUser) -> Result<(), CommandError> {
    if operator.is_superadmin {
        return Ok(());
    }
    Err(CommandError::new(
        "DESKTOP_ACCESS_DENIED",
        "Pemulihan database dari cadangan hanya dapat dilakukan Superadmin.",
    ))
}

#[cfg(test)]
mod pemulihan_superadmin_tests {
    #[test]
    fn kedua_command_pemulihan_menolak_bukan_superadmin() {
        let sumber = include_str!("commands.rs");
        for nama in ["desktop_import_database(", "desktop_import_database_bytes("] {
            let mulai = sumber.find(&format!("pub fn {nama}")).expect("command ada");
            let badan = sumber[mulai..].split("\n}\n").next().expect("badan");
            assert!(
                badan.contains("tolak_pemulihan_bukan_superadmin(&operator)?;"),
                "{nama} wajib menolak non-Superadmin"
            );
        }
        assert!(super::super::turso::SUPERADMIN_ONLY_PERMISSIONS.contains(&"database_backup.restore"));
    }
}

/// Kelola operator dan role hanya untuk Superadmin, sama dengan route Web
/// (`requireWebPermission(…, true)`). Izinnya sendiri juga khusus Superadmin
/// (`SUPERADMIN_ONLY_PERMISSIONS`), tetapi role lama bisa saja sudah memegangnya
/// lewat Desktop sebelum aturan itu dieja di Rust (temuan T-31).
fn wajib_superadmin(operator: &OperatorUser) -> Result<(), CommandError> {
    if operator.is_superadmin {
        return Ok(());
    }
    Err(CommandError::new(
        "DESKTOP_ACCESS_DENIED",
        "Hanya Superadmin yang dapat mengelola operator dan role.",
    ))
}

fn tolak_bukan_superadmin(operator: &OperatorUser) -> Result<(), CommandError> {
    if operator.is_superadmin {
        return Ok(());
    }
    Err(CommandError::new(
        "DESKTOP_ACCESS_DENIED",
        "Daftar perangkat hanya dapat dikelola Superadmin.",
    ))
}

#[cfg(test)]
mod tests_offline_login {
    use super::*;

    /// Regresi: provisioning Mode Database Lokal pernah berhenti dengan
    /// "Alamat database wajib diisi" pada perangkat baru.
    ///
    /// Formulirnya memang tidak menampilkan kolom alamat — mode lokal tidak
    /// punya alamat — sehingga frontend mengirim string kosong. Versi
    /// sebelumnya memeriksa alamat SEBELUM melihat provider, jadi pengguna
    /// diminta mengisi sesuatu yang tidak pernah bisa diisi.
    #[test]
    fn mode_lokal_tidak_menuntut_alamat_saat_provisioning() {
        let directory = tempfile::tempdir().expect("direktori sementara");
        storage::initialize(directory.path()).expect("skema lokal");
        let state = DesktopState {
            server_origin: std::sync::RwLock::new("http://localhost:3000".to_string()),
            offline_max_age_hours: 24,
            data_dir: directory.path().to_path_buf(),
            http: reqwest::Client::new(),
            turso_config: std::sync::RwLock::new(None),
            session: std::sync::Mutex::new(None),
            vault_lock: std::sync::Mutex::new(()),
        };

        let config = resolve_bootstrap_turso_config(
            &state,
            Some(String::new()),
            Some(String::new()),
            Some(turso::DatabaseProvider::LocalFile),
            Some(false),
        )
        .expect("mode lokal harus diterima tanpa alamat");

        assert!(config.provider.is_local_file());
        assert!(!config.requires_auth_token());
        assert_eq!(
            config.local_file_path().expect("lokasi hub"),
            state.local_hub_path(),
            "lokasi hub bawaan harus sama dengan yang dipakai set_database_config"
        );
    }

    /// Provider selain lokal TETAP menuntut alamat: perangkat yang belum
    /// dikonfigurasi tidak punya database untuk diperiksa.
    #[test]
    fn provider_remote_tetap_menuntut_alamat() {
        let directory = tempfile::tempdir().expect("direktori sementara");
        storage::initialize(directory.path()).expect("skema lokal");
        let state = DesktopState {
            server_origin: std::sync::RwLock::new("http://localhost:3000".to_string()),
            offline_max_age_hours: 24,
            data_dir: directory.path().to_path_buf(),
            http: reqwest::Client::new(),
            turso_config: std::sync::RwLock::new(None),
            session: std::sync::Mutex::new(None),
            vault_lock: std::sync::Mutex::new(()),
        };

        let error = resolve_bootstrap_turso_config(
            &state,
            Some(String::new()),
            None,
            Some(turso::DatabaseProvider::Turso),
            None,
        )
        .expect_err("Turso tanpa alamat harus ditolak");
        assert_eq!(error.code, "TURSO_NOT_CONFIGURED");
    }

    fn operator(totp_enabled: bool) -> OperatorUser {
        OperatorUser {
            id: 7,
            kode_operator: "OP-007".into(),
            nama_operator: "Operator Uji".into(),
            username: "operator.uji".into(),
            role: "Operator".into(),
            role_id: 2,
            role_key: "operator".into(),
            is_superadmin: false,
            permissions: vec!["sync.view".into()],
            permission_revision: 1,
            require_scan_photo: false,
            require_scan_ip_allowlist: false,
            totp_enabled,
            id_karyawan: None,
            login_at: None,
        }
    }

    /// Jalur offline hanya memeriksa username + password. Tanpa gerbang ini,
    /// perangkat yang punya cache offline menjadi cara termudah melewati 2FA.
    #[test]
    fn akun_ber_2fa_ditolak_pada_jalur_offline() {
        let error =
            assert_offline_login_allowed(&operator(true)).expect_err("harus ditolak");
        assert_eq!(error.code, "TOTP_REQUIRED_ONLINE");
    }

    #[test]
    fn akun_tanpa_2fa_tetap_boleh_masuk_offline() {
        assert!(assert_offline_login_allowed(&operator(false)).is_ok());
    }

    /// Kode penolakannya WAJIB berbeda dari ketiga kode 2FA jalur online.
    /// Ketiganya sudah punya penanganan khusus di frontend — memakai kode yang
    /// sama akan memunculkan layar "masukkan kode" yang tidak akan pernah bisa
    /// diselesaikan pengguna selama perangkatnya offline.
    /// Frontend menyalakan layar "masukkan kode" dengan MENCOCOKKAN TEKS pesan
    /// (`desktop-session-store.ts`), bukan kode error. Pesan penolakan offline
    /// karena itu tidak boleh memuat frasa pemicunya: kalau memuat, pengguna
    /// akan disodori kolom kode yang tidak akan pernah bisa diselesaikan selama
    /// perangkatnya offline.
    #[test]
    fn pesan_offline_tidak_memuat_frasa_pemicu_layar_kode() {
        let error =
            assert_offline_login_allowed(&operator(true)).expect_err("harus ditolak");
        for frasa in ["aplikasi autentikator", "kode 6 digit"] {
            assert!(
                !error.message.contains(frasa),
                "pesan offline tidak boleh memuat frasa pemicu: {frasa}"
            );
        }
    }

    #[test]
    fn kode_penolakan_offline_tidak_bentrok_dengan_kode_2fa_online() {
        let error =
            assert_offline_login_allowed(&operator(true)).expect_err("harus ditolak");
        for online_code in ["TOTP_REQUIRED", "TOTP_INVALID", "TOTP_ENROLLMENT_REQUIRED"] {
            assert_ne!(error.code, online_code);
        }
    }
}

#[tauri::command]
pub fn desktop_inventory_list(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::list_inventory(&state)
}

/// Penerima dibaca dengan izin mencatat, bukan `employees.view`: petugas
/// gudang perlu memilih penerima tanpa melihat seluruh data karyawan.
#[tauri::command]
pub fn desktop_inventory_recipients(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.record")?;
    inventory::list_recipients(&state)
}

#[tauri::command]
pub fn desktop_inventory_save_item(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.manage")?;
    inventory::save_item(&state, draft)
}

/// Daftar awalan kode barang. Diatur oleh pemegang `inventory.manage`, bukan
/// `branding.manage`, supaya petugas gudang bisa mengelolanya sendiri.
#[tauri::command]
pub fn desktop_inventory_save_code_prefixes(
    state: State<'_, DesktopState>,
    prefixes: Vec<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.manage")?;
    inventory::save_code_prefixes(&state, prefixes)
}

/// Kolom tambahan barang: tambah, ganti nama, atau nonaktifkan.
#[tauri::command]
pub fn desktop_inventory_save_column(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.manage")?;
    inventory::save_column(&state, draft)
}

/// Hapus permanen kolom tambahan beserta isinya di semua barang.
#[tauri::command]
pub fn desktop_inventory_delete_column(
    state: State<'_, DesktopState>,
    id_kolom: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.column.delete")?;
    inventory::delete_column(&state, &id_kolom)
}

/// Hapus barang salah input: hanya bila tanpa unit dan setiap mutasinya dibatalkan.
#[tauri::command]
pub fn desktop_inventory_delete_item(
    state: State<'_, DesktopState>,
    id_barang: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.item.delete")?;
    inventory::delete_item(&state, &id_barang)
}

#[tauri::command]
pub fn desktop_inventory_record_mutation(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    // Izinnya ditentukan alasan: penghapusan stok (Rusak/Afkir, Hilang,
    // Kedaluwarsa) menuntut `inventory.adjust`, dan diperiksa sebelum apa pun
    // ditulis.
    let alasan = draft.get("alasan").and_then(Value::as_str).unwrap_or("");
    let operator = require_permission(&state, inventory::izin_untuk_alasan(alasan))?;
    inventory::record_mutation(&state, &operator.username, draft)
}

#[tauri::command]
pub fn desktop_inventory_loans(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::list_loans(&state)
}

/// Isi berita acara, termasuk kop perusahaan. Izinnya `inventory.view` karena
/// isinya sama dengan yang sudah terlihat di kartu stok.
#[tauri::command]
pub fn desktop_inventory_document(
    state: State<'_, DesktopState>,
    id_mutasi: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::document(&state, &id_mutasi)
}

#[tauri::command]
pub fn desktop_inventory_opname_history(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::opname_history(&state)
}

#[tauri::command]
pub fn desktop_inventory_procurement(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::procurement(&state, &dari, &sampai)
}

/// Membuka servis aset, atau mengubah isian servis yang masih terbuka.
#[tauri::command]
pub fn desktop_inventory_service_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory::save_service(&state, &operator.username, draft)
}

/// Menutup servis; kondisi barang yang berubah dicatat sebagai mutasi.
#[tauri::command]
pub fn desktop_inventory_service_close(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory::close_service(&state, &operator.username, draft)
}

/// Membatalkan servis yang belum ditutup. Stok tidak berubah.
#[tauri::command]
pub fn desktop_inventory_service_cancel(
    state: State<'_, DesktopState>,
    id_servis: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory::cancel_service(&state, &operator.username, &id_servis, &alasan)
}

/// Pengajuan pembelian untuk tab Pengajuan dan Keuangan: yang masih terbuka,
/// plus yang sudah selesai dalam rentang tanggal.
#[tauri::command]
pub fn desktop_inventory_request_list(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &["inventory.view", "accounting.view"])?;
    inventory_pengajuan::list_requests(&state, &dari, &sampai)
}

/// Mengajukan pembelian, atau mengubah pengajuan yang masih Menunggu.
#[tauri::command]
pub fn desktop_inventory_request_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory_pengajuan::save_request(&state, &operator.username, operator.is_superadmin, draft)
}

/// Membatalkan pengajuan yang masih Menunggu.
#[tauri::command]
pub fn desktop_inventory_request_cancel(
    state: State<'_, DesktopState>,
    id_pengajuan: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory_pengajuan::cancel_request(&state, &operator.username, operator.is_superadmin, &id_pengajuan, &alasan)
}

/// Menutup pengajuan yang sisanya tidak akan datang.
#[tauri::command]
pub fn desktop_inventory_request_close(
    state: State<'_, DesktopState>,
    id_pengajuan: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory_pengajuan::close_request(&state, &operator.username, &id_pengajuan, &alasan)
}

/// Mencatat penerimaan barang berfoto untuk pengajuan yang sudah di-ACC.
#[tauri::command]
pub fn desktop_inventory_receipt_create(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.record")?;
    inventory_pengajuan::receive_request(&state, &operator.username, draft)
}

// ── Perjalanan driver / surat jalan (v34) ───────────────────────────────────

/// Simpan jenis kendaraan. Tarif baru atau berubah butuh `trip.tariff`.
#[tauri::command]
pub fn desktop_trip_vehicle_type_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "fleet.manage")?;
    let boleh_ubah_tarif = require_permission(&state, "trip.tariff").is_ok();
    driver::simpan_daftar_tarif(&state, &driver::DAFTAR_JENIS_KENDARAAN, boleh_ubah_tarif, draft)
}

/// Simpan kategori tujuan. Tarif baru atau berubah butuh `trip.tariff`.
#[tauri::command]
pub fn desktop_trip_destination_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "fleet.manage")?;
    let boleh_ubah_tarif = require_permission(&state, "trip.tariff").is_ok();
    driver::simpan_daftar_tarif(&state, &driver::DAFTAR_KATEGORI_TUJUAN, boleh_ubah_tarif, draft)
}

/// Simpan kendaraan (plat unik di aplikasi).
#[tauri::command]
pub fn desktop_trip_vehicle_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "fleet.manage")?;
    driver::simpan_kendaraan(&state, draft)
}

/// Simpan lokasi terdaftar (pool, tempat muat, tempat bongkar).
#[tauri::command]
pub fn desktop_trip_place_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "fleet.manage")?;
    driver::simpan_lokasi(&state, draft)
}

/// Buat surat jalan, atau ubah yang masih Direncanakan.
#[tauri::command]
pub fn desktop_trip_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.manage")?;
    driver::simpan_perjalanan(&state, &operator.username, draft)
}

/// Tandai surat jalan sudah dicetak.
#[tauri::command]
pub fn desktop_trip_mark_printed(
    state: State<'_, DesktopState>,
    id_perjalanan: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.manage")?;
    driver::tandai_dicetak(&state, &id_perjalanan)
}

/// Pindahkan upah surat jalan Selesai ke driver lain; kosong = aturan bawaan.
#[tauri::command]
pub fn desktop_trip_wage_recipient(
    state: State<'_, DesktopState>,
    id_perjalanan: String,
    id_karyawan: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.tariff")?;
    driver::atur_penerima_upah(&state, &id_perjalanan, id_karyawan.as_deref())
}

/// Catat satu pembayaran upah surat jalan per driver (`trip.pay`).
#[tauri::command]
pub fn desktop_trip_pay(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.pay")?;
    driver::catat_bayar_upah(&state, &operator.username, draft)
}

/// Batalkan pembayaran upah (`batal-<id_bayar>`); alasan wajib.
#[tauri::command]
pub fn desktop_trip_pay_cancel(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.pay")?;
    if let Some(id_bayar) = draft.get("id_bayar").and_then(Value::as_str) {
        pemisahan_tugas::tolak_batal_sendiri(&state, &operator, pemisahan_tugas::PENCATAT_BAYAR_UPAH_SQL, id_bayar)?;
    }
    driver::batal_bayar_upah(&state, &operator.username, draft)
}

/// Surat jalan dalam rentang tanggal untuk rekap upah (batas lebih besar dari daftar).
#[tauri::command]
pub fn desktop_trip_wage_recap(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &["trip.view", "trip.pay"])?;
    driver::rekap_upah(&state, &dari, &sampai)
}

/// Riwayat pembayaran upah menurut tanggal bayar, untuk riwayat dan tanda terima.
#[tauri::command]
pub fn desktop_trip_payments(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &["trip.view", "trip.pay"])?;
    driver::daftar_bayar_upah(&state, &dari, &sampai)
}

/// Laporan dari HP driver. Cakupannya personil milik akun yang login, bukan
/// payload: hanya surat jalan yang sedang ditugaskan kepadanya (aturan 44).
#[tauri::command]
pub fn desktop_trip_report(
    state: State<'_, DesktopState>,
    draft: Value,
    foto: Option<driver::FotoLaporanDraft>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.report")?;
    driver::catat_laporan(&state, &operator.username, Some(karyawan_sesi(&operator)?), draft, foto)
}

/// Daftar pilihan formulir perjalanan: jenis, kategori, kendaraan, lokasi, personil.
#[tauri::command]
pub fn desktop_trip_master(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_any_permission(&state, &["trip.view", "trip.manage", "fleet.manage"])?;
    driver::master_perjalanan(&state)
}

/// Surat jalan dalam rentang tanggal beserta status, penugasan, dan tanda tinjau.
#[tauri::command]
pub fn desktop_trip_list(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.view")?;
    driver::daftar_perjalanan(&state, &dari, &sampai)
}

/// Rincian satu surat jalan: muatan dan linimasa laporan.
#[tauri::command]
pub fn desktop_trip_detail(
    state: State<'_, DesktopState>,
    id_perjalanan: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.view")?;
    driver::rincian_perjalanan(&state, &id_perjalanan)
}

/// Foto satu laporan: salinan lokal, atau dari cloud. `null` = belum terkirim
/// atau sedang offline.
#[tauri::command]
pub async fn desktop_trip_report_photo(
    state: State<'_, DesktopState>,
    id_laporan: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.view")?;
    if let Some(foto) = driver::foto_laporan_lokal(&state, &id_laporan)? {
        return Ok(foto);
    }
    let Ok(client) = state.get_turso_client() else {
        return Ok(Value::Null);
    };
    match tokio::time::timeout(SCAN_PHOTO_CLOUD_TIMEOUT, client.get_trip_report_photo(&id_laporan)).await {
        Ok(Ok(foto)) => Ok(foto),
        _ => Ok(Value::Null),
    }
}

/// Satu siklus masa simpan foto laporan 90 hari, dipanggil runner berkala dari
/// setiap sesi: aturannya tetap, tidak ada pilihan pengguna. Lokal selalu;
/// cloud bila tersambung (kegagalan cloud tidak membatalkan bagian lokal).
#[tauri::command]
pub async fn desktop_trip_photo_cleanup(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_session(&state)?;
    let lokal = driver::hapus_foto_lama_lokal(&state)?;
    let cloud = match state.get_turso_client() {
        Ok(client) => client.hapus_foto_laporan_lama().await.ok(),
        Err(_) => None,
    };
    Ok(json!({ "lokal": lokal, "cloud": cloud }))
}

/// Jumlah foto yang terhapus dalam 7 hari, untuk peringatan "unduh dulu".
/// Dari cloud (tempat semua foto berkumpul), atau salinan lokal saat offline.
#[tauri::command]
pub async fn desktop_trip_photo_expiring(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.view")?;
    if let Ok(client) = state.get_turso_client() {
        if let Ok(Ok(hasil)) =
            tokio::time::timeout(SCAN_PHOTO_CLOUD_TIMEOUT, client.foto_laporan_segera_dihapus()).await
        {
            return Ok(hasil);
        }
    }
    driver::foto_segera_dihapus_lokal(&state)
}

/// Awalan nomor surat jalan (Pengaturan). Nomor yang sudah ada tidak berubah.
#[tauri::command]
pub fn desktop_trip_prefix_save(
    state: State<'_, DesktopState>,
    prefix: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "trip.manage")?;
    driver::simpan_prefix(&state, &prefix)
}

fn karyawan_sesi(operator: &OperatorUser) -> Result<&str, CommandError> {
    operator.id_karyawan.as_deref().ok_or_else(|| {
        CommandError::new(
            "DESKTOP_ACCESS_DENIED",
            "Akun ini belum ditautkan ke data personil. Hubungi Admin.",
        )
    })
}

/// Perjalanan milik driver yang login (disaring di backend, bukan di UI).
#[tauri::command]
pub fn desktop_trip_mine(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.report")?;
    driver::perjalanan_saya(&state, karyawan_sesi(&operator)?, &dari, &sampai)
}

/// Rincian perjalanan yang sedang ditugaskan kepada driver yang login.
#[tauri::command]
pub fn desktop_trip_my_detail(
    state: State<'_, DesktopState>,
    id_perjalanan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.report")?;
    driver::rincian_saya(&state, karyawan_sesi(&operator)?, &id_perjalanan)
}

/// Laporan dari dispatcher: ganti Langsung, setujui/tolak ganti dari driver,
/// Tidak Jalan, dan Selesai. Membatalkan perjalanan butuh `trip.cancel`.
#[tauri::command]
pub fn desktop_trip_dispatch_report(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "trip.manage")?;
    if draft.get("jenis").and_then(Value::as_str) == Some("Dibatalkan") {
        require_permission(&state, "trip.cancel")?;
    }
    driver::catat_laporan(&state, &operator.username, None, draft, None)
}

/// Satu foto penerimaan: salinan lokal, atau dari cloud bila perangkat ini
/// tidak mencatatnya. `null` = belum terkirim atau sedang offline.
#[tauri::command]
pub async fn desktop_inventory_receipt_photo(
    state: State<'_, DesktopState>,
    id_foto: String,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &["inventory.view", "accounting.view"])?;
    if let Some(foto) = inventory_pengajuan::receipt_photo_local(&state, &id_foto)? {
        return Ok(foto);
    }
    let Ok(client) = state.get_turso_client() else {
        return Ok(Value::Null);
    };
    match tokio::time::timeout(SCAN_PHOTO_CLOUD_TIMEOUT, client.get_receipt_photo(&id_foto)).await {
        Ok(Ok(foto)) => Ok(foto),
        _ => Ok(Value::Null),
    }
}

/// ACC atau Tolak pengajuan pembelian (akuntansi).
#[tauri::command]
pub fn desktop_inventory_request_decide(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.manage")?;
    inventory_pengajuan::decide_request(&state, &operator.username, operator.is_superadmin, draft)
}

/// Kontrak cicilan pembelian beserta jadwal dan pembayarannya (tab Cicilan).
#[tauri::command]
pub fn desktop_installment_list(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    cicilan::list_installments(&state)
}

/// ACC ulang syarat final cicilan yang lebih mahal dari yang di-ACC.
#[tauri::command]
pub fn desktop_installment_reapprove(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.manage")?;
    cicilan::reapprove(&state, &operator.username, operator.is_superadmin, draft)
}

/// Menutup kontrak cicilan (barang ditarik, retur, putus kontrak).
#[tauri::command]
pub fn desktop_installment_close(
    state: State<'_, DesktopState>,
    id_cicilan: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "installment.cancel")?;
    cicilan::close(&state, &operator.username, &id_cicilan, &alasan)
}

/// Mencatat pembayaran atau denda cicilan beserta jurnalnya.
#[tauri::command]
pub fn desktop_installment_payment(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.manage")?;
    cicilan::record_payment(&state, &operator.username, draft)
}

/// Membatalkan pembayaran cicilan dengan jurnal pembalik.
#[tauri::command]
pub fn desktop_installment_payment_cancel(
    state: State<'_, DesktopState>,
    id_bayar: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "installment.cancel")?;
    // T-39: catatan tidak dibatalkan pencatatnya sendiri.
    pemisahan_tugas::tolak_batal_sendiri(&state, &operator, pemisahan_tugas::PENCATAT_BAYAR_CICILAN_SQL, &id_bayar)?;
    cicilan::cancel_payment(&state, &operator.username, &id_bayar, &alasan)
}

/// Riwayat servis per rentang tanggal dibawa, opsional untuk satu barang.
#[tauri::command]
pub fn desktop_inventory_service_history(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
    id_barang: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::service_history(&state, &dari, &sampai, id_barang)
}

/// Pengadaan dan hibah yang belum dijurnal, plus jurnal yang mutasinya sudah dibatalkan.
#[tauri::command]
pub fn desktop_inventory_journal_pending(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    inventory::journal_pending(&state, &dari, &sampai)
}

/// Menjurnal baris inventaris yang dicentang dan membalik jurnal yatimnya.
#[tauri::command]
pub fn desktop_inventory_journal_post(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.manage")?;
    inventory::journal_post(&state, &operator.username, draft)
}

#[tauri::command]
pub fn desktop_inventory_record_opname(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.adjust")?;
    inventory::record_opname(&state, &operator.username, draft)
}

#[tauri::command]
pub fn desktop_inventory_cancel_mutation(
    state: State<'_, DesktopState>,
    id_mutasi: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.adjust")?;
    pemisahan_tugas::tolak_batal_sendiri(&state, &operator, pemisahan_tugas::PENCATAT_MUTASI_INVENTARIS_SQL, &id_mutasi)?;
    inventory::cancel_mutation(&state, &operator.username, &id_mutasi, &alasan)
}

#[tauri::command]
pub fn desktop_inventory_stock_card(
    state: State<'_, DesktopState>,
    id_barang: String,
    tempat: Option<String>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.view")?;
    inventory::stock_card(&state, &id_barang, tempat, &dari, &sampai)
}

/// Mendaftarkan stok aset yang belum bernomor menjadi unit. Jumlah stok tidak
/// berubah, jadi cukup `inventory.manage` seperti pengaturan barang lain.
#[tauri::command]
pub fn desktop_inventory_register_units(
    state: State<'_, DesktopState>,
    id_barang: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "inventory.manage")?;
    inventory::register_units(&state, &operator.username, &id_barang)
}

/// Nomor seri dan catatan satu unit.
#[tauri::command]
pub fn desktop_inventory_save_unit(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "inventory.manage")?;
    inventory::save_unit(&state, draft)
}

/// Bagan akun beserta penanda akun sistem dan akun yang sudah dipakai jurnal.
#[tauri::command]
pub fn desktop_accounting_accounts(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::list_accounts(&state)
}

#[tauri::command]
pub fn desktop_accounting_save_account(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.manage")?;
    accounting::save_account(&state, draft)
}

/// Hapus permanen akun yang belum pernah dipakai jurnal atau transaksi.
#[tauri::command]
pub fn desktop_accounting_delete_account(
    state: State<'_, DesktopState>,
    id_akun: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.account.delete")?;
    accounting::delete_account(&state, &id_akun)
}

#[tauri::command]
pub fn desktop_accounting_journals(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
    sumber: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::list_journals(&state, &dari, &sampai, sumber.as_deref())
}

#[tauri::command]
pub fn desktop_accounting_journal(
    state: State<'_, DesktopState>,
    id_jurnal: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::get_journal(&state, &id_jurnal)
}

/// Jurnal umum manual. Header dan seluruh barisnya ditulis dalam satu
/// transaksi lokal dan satu event outbox.
#[tauri::command]
pub fn desktop_accounting_post_journal(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.manage")?;
    accounting::post_journal(&state, &operator.username, draft)
}

/// Pembatalan menuntut izin sensitif tersendiri: jurnal pembalik mengubah
/// saldo setiap akun yang disentuh jurnal asalnya.
#[tauri::command]
pub fn desktop_accounting_reverse_journal(
    state: State<'_, DesktopState>,
    id_jurnal: String,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.reverse")?;
    accounting::reverse_journal(&state, &operator.username, &id_jurnal, &alasan)
}

#[tauri::command]
pub fn desktop_accounting_ledger(
    state: State<'_, DesktopState>,
    id_akun: String,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::ledger(&state, &id_akun, &dari, &sampai)
}

#[tauri::command]
pub fn desktop_accounting_trial_balance(
    state: State<'_, DesktopState>,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::trial_balance(&state, &sampai)
}

/// Laporan Posisi Keuangan per tanggal (ISAK 35).
#[tauri::command]
pub fn desktop_accounting_report_position(
    state: State<'_, DesktopState>,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::report_position(&state, &sampai)
}

/// Laporan Penghasilan Komprehensif untuk satu rentang (ISAK 35).
#[tauri::command]
pub fn desktop_accounting_report_activity(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::report_activity(&state, &dari, &sampai)
}

/// Laporan Arus Kas metode langsung untuk akun kas yang dipilih.
#[tauri::command]
pub fn desktop_accounting_report_cashflow(
    state: State<'_, DesktopState>,
    dari: String,
    sampai: String,
    akun_kas: Vec<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    accounting::report_cashflow(&state, &dari, &sampai, &akun_kas)
}

/// Daftar kasbon beserta sisa yang dihitung dari mutasinya.
#[tauri::command]
pub fn desktop_loan_list(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "loan.view")?;
    loan::list_loans(&state)
}

#[tauri::command]
pub fn desktop_loan_detail(
    state: State<'_, DesktopState>,
    id_pinjaman: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "loan.view")?;
    loan::loan_detail(&state, &id_pinjaman)
}

/// Personil aktif untuk dipilih sebagai peminjam, dengan izin kasbon (bukan
/// `employees.view`): bendahara tidak perlu melihat seluruh data kepegawaian.
#[tauri::command]
pub fn desktop_loan_people(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "loan.manage")?;
    loan::loan_people(&state)
}

#[tauri::command]
pub fn desktop_loan_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "loan.manage")?;
    loan::save_loan(&state, &operator.username, draft)
}

/// Menyetujui (sekaligus mencairkan), menolak, atau membatalkan kasbon. Izin
/// sensitif: uang perusahaan berpindah atau piutangnya dihapus dari pembukuan.
#[tauri::command]
pub fn desktop_loan_decide(
    state: State<'_, DesktopState>,
    id_pinjaman: String,
    aksi: String,
    id_akun_kas: Option<String>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "loan.approve")?;
    if let Some((diajukan_oleh, id_karyawan)) = loan::pencatat_dan_peminjam(&state, &id_pinjaman)? {
        if let Some(alasan) = loan::pemutus_kasbon_ditolak(
            &aksi,
            &operator.username,
            operator.id_karyawan.as_deref(),
            operator.is_superadmin,
            &diajukan_oleh,
            &id_karyawan,
        ) {
            return Err(CommandError::new("VALIDATION_ERROR", alasan));
        }
    }
    loan::decide_loan(
        &state,
        &operator.username,
        &id_pinjaman,
        &aksi,
        id_akun_kas.as_deref(),
    )
}

#[tauri::command]
pub fn desktop_loan_pay_off(
    state: State<'_, DesktopState>,
    id_pinjaman: String,
    jumlah: i64,
    id_akun_kas: Option<String>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "loan.manage")?;
    loan::pay_off_loan(
        &state,
        &operator.username,
        &id_pinjaman,
        jumlah,
        id_akun_kas.as_deref(),
    )
}

#[tauri::command]
pub fn desktop_loan_defer(
    state: State<'_, DesktopState>,
    id_pinjaman: String,
    periode: String,
    alasan: Option<String>,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "loan.manage")?;
    loan::defer_loan(
        &state,
        &operator.username,
        &id_pinjaman,
        &periode,
        alasan.as_deref(),
    )
}

#[tauri::command]
pub fn desktop_loan_undefer(
    state: State<'_, DesktopState>,
    id_tunda: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "loan.manage")?;
    loan::undefer_loan(&state, &id_tunda)
}

/// Batas tutup buku yang berlaku dan riwayatnya.
#[tauri::command]
pub fn desktop_accounting_close_status(
    state: State<'_, DesktopState>,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    tutup_buku::status(&state)
}

/// Tutup buku sampai satu tanggal: izin sensitif, karena setelahnya perangkat
/// ini menolak setiap pencatatan bertanggal di periode itu.
#[tauri::command]
pub fn desktop_accounting_close(
    state: State<'_, DesktopState>,
    sampai: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.close")?;
    tutup_buku::close(&state, &operator.username, &sampai)
}

/// Buka kembali periode yang terakhir ditutup, dengan alasan.
#[tauri::command]
pub fn desktop_accounting_reopen(
    state: State<'_, DesktopState>,
    alasan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.close")?;
    tutup_buku::reopen(&state, &operator.username, &alasan)
}

/// Bahan tinjauan satu tutup buku (bentrokan atau saldo yang berubah).
#[tauri::command]
pub fn desktop_accounting_close_review(
    state: State<'_, DesktopState>,
    id_tutup: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    tutup_buku::review(&state, &id_tutup)
}

/// Putuskan tutup buku yang menunggu keputusan: dipakai atau ditolak.
#[tauri::command]
pub fn desktop_accounting_close_decide(
    state: State<'_, DesktopState>,
    id_tutup: String,
    keputusan: String,
    catatan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.close")?;
    tutup_buku::decide(&state, &operator.username, &id_tutup, &keputusan, &catatan)
}

/// Catat tutup buku yang saldonya berubah ke antrean Telegram Keuangan;
/// dipanggil komponen latar tiap 30 menit.
#[tauri::command]
pub async fn desktop_accounting_close_notify(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "accounting.view")?;
    tutup_buku::notify(&state).await
}

/// Tutup ulang tutup buku yang saldonya berubah sejak ditutup.
#[tauri::command]
pub fn desktop_accounting_close_revise(
    state: State<'_, DesktopState>,
    id_tutup: String,
    catatan: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "accounting.close")?;
    tutup_buku::revise(&state, &operator.username, &id_tutup, &catatan)
}

/// Simpan banyak hari libur sekaligus (rentang tanggal).
#[tauri::command]
pub fn desktop_create_holidays_bulk(
    state: State<'_, DesktopState>,
    entries: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "holidays.manage")?;
    operational::create_holidays_bulk(&state, &entries)
}

// ── HRIS fase 1 (v36) ──────────────────────────────────────────────────────

fn punya_izin(operator: &OperatorUser, izin: &str) -> bool {
    operator.is_superadmin || operator.permissions.iter().any(|p| p == izin)
}

/// Master organisasi, nama divisi lama, tanda, dan angka bawaan kontrak.
#[tauri::command]
pub fn desktop_hr_org(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "employees.view")?;
    hris::organisasi(&state)
}

/// Simpan cabang (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_branch_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hris::simpan_master(&state, &hris::MASTER_CABANG, &draft)
}

/// Simpan divisi; ganti nama mencadangkan nama lama (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_division_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hris::simpan_master(&state, &hris::MASTER_DIVISI, &draft)
}

/// Simpan jabatan (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_position_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hris::simpan_master(&state, &hris::MASTER_JABATAN, &draft)
}

/// Hapus cabang, divisi, jabatan, atau jenis pengajuan yang bukan bawaan dan
/// tidak pernah dipakai; selain itu ditolak dengan saran menonaktifkan
/// (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_master_delete(state: State<'_, DesktopState>, jenis: String, id: String) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hris::hapus_master(&state, &jenis, &id)
}

/// Simpan angka bawaan kontrak (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_settings_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hris::simpan_pengaturan(&state, &draft)
}

/// Kontrak satu karyawan, atau ringkasan status kerja semua karyawan.
#[tauri::command]
pub fn desktop_hr_contracts(
    state: State<'_, DesktopState>,
    id_karyawan: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "employees.view")?;
    hris::kontrak(&state, id_karyawan.as_deref().filter(|id| !id.is_empty()))
}

/// Catat kontrak baru (`hr.contract.manage`).
#[tauri::command]
pub fn desktop_hr_contract_create(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.contract.manage")?;
    hris::catat_kontrak(&state, &operator.username, &draft)
}

/// Batalkan kontrak dengan alasan (`hr.contract.manage`).
#[tauri::command]
pub fn desktop_hr_contract_cancel(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.contract.manage")?;
    hris::batal_kontrak(&state, &operator.username, &draft)
}

/// Profil karyawan (khusus cloud); hanya kelompok yang izinnya dipegang.
#[tauri::command]
pub async fn desktop_hr_profile(
    state: State<'_, DesktopState>,
    id_karyawan: String,
) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.personal.view", "hr.finance.view"])?;
    let turso = state.get_turso_client()?;
    hris::profil(
        &turso,
        &id_karyawan,
        punya_izin(&operator, "hr.personal.view"),
        punya_izin(&operator, "hr.finance.view"),
    )
    .await
}

/// Simpan data pribadi (`hr.personal.manage`, khusus cloud).
#[tauri::command]
pub async fn desktop_hr_profile_save_personal(
    state: State<'_, DesktopState>,
    id_karyawan: String,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.personal.manage")?;
    let turso = state.get_turso_client()?;
    hris::simpan_profil(&turso, &id_karyawan, "pribadi", &draft, &operator.username).await
}

/// Simpan data keuangan (`hr.finance.manage`, sensitif, khusus cloud).
#[tauri::command]
pub async fn desktop_hr_profile_save_finance(
    state: State<'_, DesktopState>,
    id_karyawan: String,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.finance.manage")?;
    let turso = state.get_turso_client()?;
    hris::simpan_profil(&turso, &id_karyawan, "keuangan", &draft, &operator.username).await
}

/// Jenis dokumen (khusus cloud).
#[tauri::command]
pub async fn desktop_hr_document_types(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_any_permission(&state, &["hr.org.manage", "hr.document.view"])?;
    let turso = state.get_turso_client()?;
    hris::jenis_dokumen(&turso).await
}

/// Simpan jenis dokumen (`hr.org.manage`, khusus cloud).
#[tauri::command]
pub async fn desktop_hr_document_types_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    let turso = state.get_turso_client()?;
    hris::simpan_jenis_dokumen(&turso, &draft).await
}

/// Dokumen satu karyawan tanpa isi berkas (`hr.document.view`).
#[tauri::command]
pub async fn desktop_hr_documents(
    state: State<'_, DesktopState>,
    id_karyawan: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.document.view")?;
    let turso = state.get_turso_client()?;
    hris::dokumen(&turso, &id_karyawan).await
}

/// Isi satu berkas dokumen (`hr.document.view`).
#[tauri::command]
pub async fn desktop_hr_document_file(
    state: State<'_, DesktopState>,
    id_berkas: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.document.view")?;
    let turso = state.get_turso_client()?;
    hris::berkas(&turso, &id_berkas).await
}

/// Simpan data dokumen (`hr.document.manage`).
#[tauri::command]
pub async fn desktop_hr_document_save(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.document.manage")?;
    let turso = state.get_turso_client()?;
    hris::simpan_dokumen(&turso, &draft, &operator.username).await
}

/// Hapus dokumen beserta berkasnya (`hr.document.manage`).
#[tauri::command]
pub async fn desktop_hr_document_delete(
    state: State<'_, DesktopState>,
    id_dokumen: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.document.manage")?;
    let turso = state.get_turso_client()?;
    hris::hapus_dokumen(&turso, &id_dokumen).await
}

/// Unggah satu berkas dokumen, maks 1 MB (`hr.document.manage`).
#[tauri::command]
pub async fn desktop_hr_document_file_add(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.document.manage")?;
    let turso = state.get_turso_client()?;
    hris::tambah_berkas(&turso, &draft).await
}

/// Hapus satu berkas dokumen (`hr.document.manage`).
#[tauri::command]
pub async fn desktop_hr_document_file_delete(
    state: State<'_, DesktopState>,
    id_berkas: String,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.document.manage")?;
    let turso = state.get_turso_client()?;
    hris::hapus_berkas(&turso, &id_berkas).await
}

// ── HRIS fase 2: pengajuan cuti, izin, sakit dan jatah cuti (§17) ──────────

/// Tanpa `hr.request.view`, pemegang `reimburse.decide` hanya melihat klaim
/// Reimburse (Keuangan tidak melihat alasan sakit, §19.5).
fn hanya_reimburse(operator: &OperatorUser) -> bool {
    !operator.is_superadmin && !operator.permissions.iter().any(|p| p == "hr.request.view")
}

/// Daftar pengajuan + status + tanda, dan semua jenis pengajuan.
#[tauri::command]
pub fn desktop_hr_requests(state: State<'_, DesktopState>, filter: Value) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.view", "reimburse.decide"])?;
    hr_pengajuan::daftar(&state, &filter, hanya_reimburse(&operator))
}

/// Riwayat keputusan satu pengajuan.
#[tauri::command]
pub fn desktop_hr_request_detail(state: State<'_, DesktopState>, id_pengajuan: String) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.view", "reimburse.decide"])?;
    hr_pengajuan::rincian(&state, &id_pengajuan, hanya_reimburse(&operator))
}

/// Ajukan atau sunting pengajuan. Urgent juga butuh `hr.request.urgent`.
#[tauri::command]
pub fn desktop_hr_request_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.request.submit")?;
    hr_pengajuan::simpan_pengajuan(&state, &operator, &draft)
}

/// Setujui, Tolak, Diketahui, atau Batal; izin rinci dinilai per aksi.
#[tauri::command]
pub fn desktop_hr_request_decide(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.submit", "hr.request.decide", "reimburse.decide"])?;
    hr_pengajuan::putuskan(&state, &operator, &draft)
}

/// Simpan jenis pengajuan (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_request_types_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hr_pengajuan::simpan_jenis(&state, &draft)
}

/// Simpan aturan cuti tahunan (`hr.org.manage`).
#[tauri::command]
pub fn desktop_hr_leave_settings_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.org.manage")?;
    hr_pengajuan::simpan_aturan(&state, &draft)
}

/// Jatah cuti per periode satu karyawan.
#[tauri::command]
pub fn desktop_hr_leave_balance(state: State<'_, DesktopState>, id_karyawan: String) -> Result<Value, CommandError> {
    require_permission(&state, "hr.request.view")?;
    hr_pengajuan::jatah(&state, &id_karyawan)
}

/// Saldo awal atau koreksi jatah (`hr.leave.adjust`).
#[tauri::command]
pub fn desktop_hr_leave_adjust(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.leave.adjust")?;
    hr_pengajuan::simpan_penyesuaian(&state, &operator.username, &draft)
}

/// Batalkan penyesuaian jatah (`hr.leave.adjust`).
#[tauri::command]
pub fn desktop_hr_leave_adjust_cancel(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.leave.adjust")?;
    hr_pengajuan::batal_penyesuaian(&state, &operator.username, &draft)
}

/// Periode cuti berakhir yang belum diproses dan cuti diuangkan.
#[tauri::command]
pub fn desktop_hr_leave_periods(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_permission(&state, "hr.request.view")?;
    hr_pengajuan::akhir_periode(&state)
}

/// Catat sisa cuti periode berakhir sebagai diuangkan (`hr.leave.adjust`).
#[tauri::command]
pub fn desktop_hr_leave_period_close(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.leave.adjust")?;
    hr_pengajuan::proses_akhir_periode(&state, &operator.username, &draft)
}

/// Daftar lampiran satu pengajuan (khusus cloud).
#[tauri::command]
pub async fn desktop_hr_request_files(
    state: State<'_, DesktopState>,
    id_pengajuan: String,
) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.view", "reimburse.decide"])?;
    let turso = state.get_turso_client()?;
    hr_pengajuan::lampiran(&turso, &id_pengajuan, hanya_reimburse(&operator)).await
}

/// Isi satu lampiran (khusus cloud).
#[tauri::command]
pub async fn desktop_hr_request_file(
    state: State<'_, DesktopState>,
    id_berkas: String,
) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.view", "reimburse.decide"])?;
    let turso = state.get_turso_client()?;
    hr_pengajuan::isi_lampiran(&turso, &id_berkas, hanya_reimburse(&operator)).await
}

/// Tambah lampiran (khusus cloud): pengaju atau HRD.
#[tauri::command]
pub async fn desktop_hr_request_file_add(
    state: State<'_, DesktopState>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.submit", "hr.request.decide", "reimburse.decide"])?;
    let turso = state.get_turso_client()?;
    hr_pengajuan::tambah_lampiran(&turso, &operator, &draft).await
}

/// Hapus lampiran (khusus cloud): pengaju atau HRD.
#[tauri::command]
pub async fn desktop_hr_request_file_delete(
    state: State<'_, DesktopState>,
    id_berkas: String,
) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &["hr.request.submit", "hr.request.decide", "reimburse.decide"])?;
    let turso = state.get_turso_client()?;
    hr_pengajuan::hapus_lampiran(&turso, &operator, &id_berkas).await
}

// ── HRIS fase 4: pembayaran terpisah reimbursement dan cuti diuangkan (§19) ─

/// Klaim Belum dibayar dan Dalam proses gaji, dan riwayat pembayaran.
#[tauri::command]
pub fn desktop_hr_reimburse_overview(state: State<'_, DesktopState>, dari: String, sampai: String) -> Result<Value, CommandError> {
    require_permission(&state, "reimburse.decide")?;
    hr_pengajuan::ringkasan_reimburse(&state, &dari, &sampai)
}

/// Catat pembayaran terpisah satu karyawan (`reimburse.decide`).
#[tauri::command]
pub fn desktop_hr_reimburse_pay(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "reimburse.decide")?;
    hr_pengajuan::catat_bayar_reimburse(&state, &operator.username, &draft)
}

/// Batalkan pembayaran terpisah (`reimburse.decide`).
#[tauri::command]
pub fn desktop_hr_reimburse_pay_cancel(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "reimburse.decide")?;
    if let Some(id_bayar) = draft.get("id_bayar").and_then(Value::as_str) {
        pemisahan_tugas::tolak_batal_sendiri(&state, &operator, pemisahan_tugas::PENCATAT_BAYAR_REIMBURSE_SQL, id_bayar)?;
    }
    hr_pengajuan::batal_bayar_reimburse(&state, &operator.username, &draft)
}

// ── HRIS fase 8: kartu "Perlu perhatian" (§23.4, dibaca dari cloud) ────────

/// Isi kartu "Perlu perhatian" di /hris. Bagian disaring per izin di backend,
/// bukan di layar (aturan 10, 44).
#[tauri::command]
pub async fn desktop_hr_attention(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &super::telegram::IZIN_PERHATIAN)?;
    let izin = super::telegram::izin_perhatian(|izin| punya_izin(&operator, izin));
    let turso = state.get_turso_client()?;
    super::telegram::perhatian(&turso, &izin).await
}

// ── HRIS fase 5: surat peringatan dan karyawan keluar (§20, khusus cloud) ──

/// SP satu karyawan (riwayat, usulan tingkat, kop) atau seluruh SP.
#[tauri::command]
pub async fn desktop_hr_warnings(
    state: State<'_, DesktopState>,
    id_karyawan: Option<String>,
) -> Result<Value, CommandError> {
    require_permission(&state, "hr.warning.view")?;
    let turso = state.get_turso_client()?;
    hr_keluar::daftar_sp(&turso, id_karyawan.as_deref().filter(|id| !id.is_empty())).await
}

/// Buat SP atau ubah teksnya (`hr.warning.manage`).
#[tauri::command]
pub async fn desktop_hr_warning_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.warning.manage")?;
    let turso = state.get_turso_client()?;
    hr_keluar::simpan_sp(&turso, operator.id_karyawan.as_deref(), &operator.username, &draft).await
}

/// Cabut SP dengan alasan (`hr.warning.cancel`, sensitif).
#[tauri::command]
pub async fn desktop_hr_warning_revoke(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.warning.cancel")?;
    let turso = state.get_turso_client()?;
    hr_keluar::cabut_sp(&turso, operator.id_karyawan.as_deref(), &operator.username, &draft).await
}

/// Daftar proses keluar dan alasan keluar.
#[tauri::command]
pub async fn desktop_hr_offboardings(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_any_permission(&state, &["hr.offboard.view", "hr.offboard.manage"])?;
    let turso = state.get_turso_client()?;
    hr_keluar::daftar_keluar(&turso).await
}

/// Rincian satu proses keluar (`id_keluar`), atau pratinjau sebelum dicatat
/// (`id_karyawan` + `id_alasan` + `tanggal_terakhir`).
#[tauri::command]
pub async fn desktop_hr_offboarding(
    state: State<'_, DesktopState>,
    id_keluar: Option<String>,
    id_karyawan: Option<String>,
    id_alasan: Option<String>,
    tanggal_terakhir: Option<String>,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &["hr.offboard.view", "hr.offboard.manage"])?;
    let turso = state.get_turso_client()?;
    if let Some(id) = id_keluar.as_deref().filter(|id| !id.is_empty()) {
        return hr_keluar::rincian_keluar(&turso, id, |karyawan, tanggal| {
            hr_keluar::muat_lokal(&state, karyawan, tanggal)
        })
        .await;
    }
    let (karyawan, alasan, tanggal) = (
        id_karyawan.unwrap_or_default(),
        id_alasan.unwrap_or_default(),
        tanggal_terakhir.unwrap_or_default(),
    );
    let (data, checklist) = hr_keluar::muat_lokal(&state, &karyawan, &tanggal)?;
    hr_keluar::pratinjau_keluar(&turso, &karyawan, &alasan, &tanggal, data, checklist).await
}

/// Catat atau ubah proses keluar yang belum berlaku (`hr.offboard.manage`).
#[tauri::command]
pub async fn desktop_hr_offboarding_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.offboard.manage")?;
    let sah = hr_keluar::validasi_keluar(&draft).map_err(inventory::invalid)?;
    let (data, _) = hr_keluar::muat_lokal(&state, &sah.id_karyawan, &sah.tanggal_terakhir)?;
    let turso = state.get_turso_client()?;
    hr_keluar::simpan_keluar(&turso, operator.id_karyawan.as_deref(), &operator.username, sah, data).await
}

/// Berlakukan proses keluar (`hr.offboard.manage`, sensitif).
#[tauri::command]
pub async fn desktop_hr_offboarding_apply(
    state: State<'_, DesktopState>,
    id_keluar: String,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.offboard.manage")?;
    let turso = state.get_turso_client()?;
    hr_keluar::berlakukan(
        &turso,
        operator.id_karyawan.as_deref(),
        operator.id,
        &operator.username,
        &id_keluar,
        |karyawan, tanggal| hr_keluar::muat_lokal(&state, karyawan, tanggal).map(|(_, checklist)| checklist),
    )
    .await
}

/// Batalkan proses keluar dengan alasan (`hr.offboard.manage`, sensitif).
#[tauri::command]
pub async fn desktop_hr_offboarding_cancel(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, "hr.offboard.manage")?;
    let turso = state.get_turso_client()?;
    hr_keluar::batalkan(&turso, operator.id_karyawan.as_deref(), &operator.username, &draft).await
}

/// Simpan alasan keluar dan pengalinya (`hr.offboard.manage`).
#[tauri::command]
pub async fn desktop_hr_exit_reasons_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, "hr.offboard.manage")?;
    let turso = state.get_turso_client()?;
    hr_keluar::simpan_alasan(&turso, &draft).await
}

// ── HRIS fase 6 (v41): penilaian kinerja (§21.9). Lokal + outbox. ──────────

const IZIN_KINERJA_BACA: [&str; 3] = [hr_kinerja::IZIN_VIEW, hr_kinerja::IZIN_ASSESS, hr_kinerja::IZIN_FINALIZE];
const IZIN_KINERJA_NILAI: [&str; 2] = [hr_kinerja::IZIN_ASSESS, hr_kinerja::IZIN_FINALIZE];

/// Template, aspek, pemetaan jabatan, dan pengaturan kinerja (keempat izin).
#[tauri::command]
pub fn desktop_hr_performance_templates(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_any_permission(
        &state,
        &[hr_kinerja::IZIN_VIEW, hr_kinerja::IZIN_ASSESS, hr_kinerja::IZIN_CONFIG, hr_kinerja::IZIN_FINALIZE],
    )?;
    hr_kinerja::templates(&state)
}

/// Simpan template, aspek, dan pemetaan jabatan (`hr.performance.config`).
#[tauri::command]
pub fn desktop_hr_performance_template_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_kinerja::IZIN_CONFIG)?;
    hr_kinerja::simpan_template(&state, &operator, &draft)
}

/// Simpan periode, ambang disiplin, dan predikat (`hr.performance.config`).
#[tauri::command]
pub fn desktop_hr_performance_settings_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, hr_kinerja::IZIN_CONFIG)?;
    hr_kinerja::simpan_pengaturan(&state, &draft)
}

/// Penilaian satu periode dan karyawan yang belum dinilai.
#[tauri::command]
pub fn desktop_hr_performance_list(state: State<'_, DesktopState>, filter: Value) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &IZIN_KINERJA_BACA)?;
    hr_kinerja::daftar(&state, &operator, &filter)
}

/// Rincian satu penilaian; SP periode itu dari cloud bila terhubung.
#[tauri::command]
pub async fn desktop_hr_performance_detail(state: State<'_, DesktopState>, id_penilaian: String) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &IZIN_KINERJA_BACA)?;
    hr_kinerja::rincian_lengkap(&state, &operator, &id_penilaian).await
}

/// Buat, ubah draf, muat ulang template, atau buat koreksi (izin rinci per aksi).
#[tauri::command]
pub fn desktop_hr_performance_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &IZIN_KINERJA_NILAI)?;
    hr_kinerja::simpan(&state, &operator, &draft)
}

/// Ajukan, Kembalikan, Final, atau Batal (izin rinci per aksi).
#[tauri::command]
pub fn desktop_hr_performance_decide(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_any_permission(&state, &IZIN_KINERJA_NILAI)?;
    hr_kinerja::putuskan(&state, &operator, &draft)
}

// ── HRIS fase 7 (v42): rekrutmen dan pelatihan (§22.9). KHUSUS CLOUD: semua
// lewat `TursoClient`, tanpa outbox; hanya Jadikan karyawan yang menulis
// karyawan + kontrak ke SQLite lokal.

const IZIN_REKRUTMEN_BACA: [&str; 2] = [hr_rekrutmen::IZIN_VIEW, hr_rekrutmen::IZIN_MANAGE];
const IZIN_PELATIHAN_BACA: [&str; 2] = [hr_pelatihan::IZIN_VIEW, hr_pelatihan::IZIN_MANAGE];

/// Daftar lowongan beserta status, hitungan pelamar, dan tanggal hapus data.
#[tauri::command]
pub async fn desktop_hr_vacancies(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_REKRUTMEN_BACA)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::daftar_lowongan(&turso).await
}

/// Buat, ubah, tutup, atau buka lagi lowongan (`hr.recruit.manage`).
#[tauri::command]
pub async fn desktop_hr_vacancy_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_rekrutmen::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::simpan_lowongan(&turso, &operator.username, &draft).await
}

/// Pelamar satu lowongan (`id_lowongan`), atau rincian satu pelamar
/// (`id_pelamar`: tahap + daftar berkas tanpa isi).
#[tauri::command]
pub async fn desktop_hr_applicants(
    state: State<'_, DesktopState>,
    id_lowongan: Option<String>,
    id_pelamar: Option<String>,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_REKRUTMEN_BACA)?;
    let turso = state.get_turso_client()?;
    match (id_pelamar.filter(|id| !id.is_empty()), id_lowongan.filter(|id| !id.is_empty())) {
        (Some(id), _) => hr_rekrutmen::rincian_pelamar(&turso, &id).await,
        (None, Some(id)) => hr_rekrutmen::daftar_pelamar(&turso, &id).await,
        (None, None) => Err(inventory::invalid("Pilih lowongan atau pelamar.")),
    }
}

/// Catat atau ubah pelamar (`hr.recruit.manage`).
#[tauri::command]
pub async fn desktop_hr_applicant_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_rekrutmen::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::simpan_pelamar(&turso, &operator.username, &draft).await
}

/// Catat tahap seleksi atau batalkan tahap terakhir (`hr.recruit.manage`).
#[tauri::command]
pub async fn desktop_hr_applicant_stage(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_rekrutmen::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::catat_tahap(&turso, &operator.username, &draft).await
}

/// Isi satu berkas lamaran.
#[tauri::command]
pub async fn desktop_hr_applicant_file(state: State<'_, DesktopState>, id_berkas: String) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_REKRUTMEN_BACA)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::berkas_pelamar(&turso, &id_berkas).await
}

/// Tambah atau hapus berkas lamaran (`hr.recruit.manage`).
#[tauri::command]
pub async fn desktop_hr_applicant_file_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, hr_rekrutmen::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::simpan_berkas(&turso, &draft).await
}

/// Jadikan pelamar karyawan, juga jalur Lanjutkan (Q-100: wajib ketiga izin
/// `hr.recruit.manage`, `employees.manage`, dan `hr.contract.manage`).
#[tauri::command]
pub async fn desktop_hr_applicant_hire(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let mut operator = None;
    for izin in hr_rekrutmen::IZIN_JADIKAN_KARYAWAN {
        operator = Some(require_permission(&state, izin)?);
    }
    let operator = operator.ok_or_else(CommandError::internal)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::jadikan_karyawan(&state, &turso, &operator, &draft).await
}

/// Hapus permanen satu pelamar sebelum masa simpannya habis
/// (`hr.recruit.delete`, sensitif).
#[tauri::command]
pub async fn desktop_hr_applicant_delete(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    require_permission(&state, hr_rekrutmen::IZIN_DELETE)?;
    let id_pelamar = inventory::payload_text(&draft, "id_pelamar").ok_or_else(|| inventory::invalid("Pelamar tidak ditemukan."))?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::hapus_pelamar(&turso, &id_pelamar).await
}

/// Retensi data pelamar (Q-33, Q-93): dijalankan `AutoFotoCleanupRunner`
/// untuk setiap sesi; aturannya tetap dan hasilnya hanya hitungan.
#[tauri::command]
pub async fn desktop_hr_recruit_cleanup(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    require_session(&state)?;
    let turso = state.get_turso_client()?;
    hr_rekrutmen::bersihkan_pelamar(&turso).await
}

/// Daftar pelatihan per tahun, rincian satu pelatihan (`id_pelatihan`), atau
/// riwayat satu karyawan (`id_karyawan`).
#[tauri::command]
pub async fn desktop_hr_trainings(
    state: State<'_, DesktopState>,
    id_pelatihan: Option<String>,
    id_karyawan: Option<String>,
    tahun: Option<i64>,
) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_PELATIHAN_BACA)?;
    let turso = state.get_turso_client()?;
    match (id_pelatihan.filter(|id| !id.is_empty()), id_karyawan.filter(|id| !id.is_empty())) {
        (Some(id), _) => hr_pelatihan::rincian(&turso, &id).await,
        (None, Some(id)) => hr_pelatihan::riwayat(&turso, &id).await,
        (None, None) => hr_pelatihan::daftar(&turso, tahun).await,
    }
}

/// Buat, ubah, atau batalkan pelatihan (`hr.training.manage`).
#[tauri::command]
pub async fn desktop_hr_training_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_pelatihan::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::simpan(&turso, &operator.username, &draft).await
}

/// Tambah, lepas, atau isi hasil peserta (`hr.training.manage`).
#[tauri::command]
pub async fn desktop_hr_training_participants_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_pelatihan::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::simpan_peserta(&turso, &operator.username, &draft).await
}

/// Simpan atau hapus sertifikat peserta lewat inti dokumen
/// (`hr.training.manage`, hanya `dok-sertifikat` yang tertaut ke peserta).
#[tauri::command]
pub async fn desktop_hr_training_certificate_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_pelatihan::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::simpan_sertifikat(&turso, &operator.username, &draft).await
}

/// Isi satu berkas sertifikat peserta.
#[tauri::command]
pub async fn desktop_hr_training_certificate_file(state: State<'_, DesktopState>, id_berkas: String) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_PELATIHAN_BACA)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::berkas_sertifikat(&turso, &id_berkas).await
}

/// Rencana dan anggaran pelatihan satu tahun: pagu, rencana beserta status
/// dan tandanya, dan ringkasan per kelompok (`prd-hris.md` §26.4).
#[tauri::command]
pub async fn desktop_hr_training_plan(state: State<'_, DesktopState>, tahun: Option<i64>) -> Result<Value, CommandError> {
    require_any_permission(&state, &IZIN_PELATIHAN_BACA)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::rencana_tahun(&turso, tahun).await
}

/// Simpan atau batalkan rencana, simpan atau hapus pagu (`hr.training.manage`).
#[tauri::command]
pub async fn desktop_hr_training_plan_save(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let operator = require_permission(&state, hr_pelatihan::IZIN_MANAGE)?;
    let turso = state.get_turso_client()?;
    hr_pelatihan::simpan_rencana(&turso, &operator.username, &draft).await
}

/// Pengaturan transfer bank (`prd-hris.md` §27.5). Daftar bank aktif cukup
/// sesi karena dipakai isian profil keuangan; rekening debet dan format aktif
/// untuk pemegang kedua izin unduh; semuanya untuk `payroll.config.manage`.
#[tauri::command]
pub async fn desktop_transfer_settings(state: State<'_, DesktopState>) -> Result<Value, CommandError> {
    let operator = require_session(&state)?;
    let atur = punya_izin(&operator, transfer::IZIN_PENGATURAN);
    if atur {
        require_permission(&state, transfer::IZIN_PENGATURAN)?;
    }
    let unduh = transfer::IZIN_UNDUH.iter().all(|izin| punya_izin(&operator, izin));
    if unduh {
        for izin in transfer::IZIN_UNDUH {
            require_permission(&state, izin)?;
        }
    }
    let turso = state.get_turso_client()?;
    transfer::pengaturan(&turso, atur, unduh).await
}

/// Simpan atau nonaktifkan satu bank, rekening debet, atau format
/// (`jenis`), khusus `payroll.config.manage` (Q-173 (a)).
#[tauri::command]
pub async fn desktop_transfer_settings_save(
    state: State<'_, DesktopState>,
    jenis: String,
    id: Option<String>,
    draft: Value,
) -> Result<Value, CommandError> {
    let operator = require_permission(&state, transfer::IZIN_PENGATURAN)?;
    let turso = state.get_turso_client()?;
    transfer::simpan_pengaturan(&turso, &operator.username, &jenis, id.as_deref(), &draft).await
}

/// Baris berkas transfer gaji satu run, wajib KEDUA izin unduh (Q-157 (a)):
/// berkasnya membuka nomor rekening semua karyawan.
#[tauri::command]
pub async fn desktop_payroll_transfer(state: State<'_, DesktopState>, draft: Value) -> Result<Value, CommandError> {
    let mut operator = None;
    for izin in transfer::IZIN_UNDUH {
        operator = Some(require_permission(&state, izin)?);
    }
    let operator = operator.ok_or_else(CommandError::internal)?;
    let turso = state.get_turso_client()?;
    transfer::berkas_transfer(&turso, &operator.username, &draft).await
}
