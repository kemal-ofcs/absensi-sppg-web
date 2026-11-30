//! Pencatat tidak boleh membatalkan catatannya sendiri, kecuali Superadmin (T-39).
//! Kembar `validations/pemisahan-tugas.ts`; pesan dan SQL diperiksa `pemisahan-tugas.test.ts`.

use rusqlite::{params, OptionalExtension};

use super::{config::DesktopState, models::CommandError, models::OperatorUser, storage};

pub const PESAN_BATAL_SENDIRI: &str =
    "Catatan yang kamu buat sendiri harus dibatalkan orang lain yang berwenang.";

pub const PENCATAT_BAYAR_CICILAN_SQL: &str = "SELECT dicatat_oleh AS pencatat FROM keu_cicilan_bayar WHERE id_bayar = ? LIMIT 1;";
pub const PENCATAT_MUTASI_INVENTARIS_SQL: &str = "SELECT dicatat_oleh AS pencatat FROM inventory_mutasi WHERE id_mutasi = ? LIMIT 1;";
pub const PENCATAT_BAYAR_UPAH_SQL: &str = "SELECT dicatat_oleh AS pencatat FROM drv_upah_bayar WHERE id_bayar = ? LIMIT 1;";
pub const PENCATAT_BAYAR_REIMBURSE_SQL: &str = "SELECT dicatat_oleh AS pencatat FROM hr_reimburse_bayar WHERE id_bayar = ? LIMIT 1;";

/// Banding nama pengguna tanpa huruf besar dan spasi tepi. Cermin
/// `pembatalDitolak` di `validations/pemisahan-tugas.ts`.
pub fn pembatal_ditolak(pembatal: &str, pencatat: &str, superadmin: bool) -> Option<&'static str> {
    if superadmin {
        return None;
    }
    let pencatat = pencatat.trim().to_lowercase();
    if pencatat.is_empty() {
        return None;
    }
    (pembatal.trim().to_lowercase() == pencatat).then_some(PESAN_BATAL_SENDIRI)
}

/// Terapkan `pembatal_ditolak` pada catatan `id`. Catatan yang tidak ada
/// dibiarkan lolos: fungsi pembatalannya sendiri yang melaporkannya.
pub fn tolak_batal_sendiri(
    state: &DesktopState,
    operator: &OperatorUser,
    sql_pencatat: &str,
    id: &str,
) -> Result<(), CommandError> {
    let pencatat: Option<String> = storage::database(&state.data_dir)?
        .query_row(sql_pencatat, params![id], |row| row.get(0))
        .optional()
        .map_err(|_| CommandError::internal())?;
    match pencatat
        .as_deref()
        .and_then(|pencatat| pembatal_ditolak(&operator.username, pencatat, operator.is_superadmin))
    {
        Some(pesan) => Err(CommandError::new("VALIDATION_ERROR", pesan)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::pembatal_ditolak;

    /// Vektor kembar `pembatalDitolak` di `pemisahan-tugas.test.ts` (T-39).
    #[test]
    fn pembatal_ditolak_kembar() {
        let kasus = [
            ("bendahara", "kepala-gudang", false, false),
            ("bendahara", "bendahara", false, true),
            (" Bendahara ", "bendahara", false, true),
            ("bendahara", "BENDAHARA ", false, true),
            ("bendahara", "bendahara", true, false),
            ("bendahara", "", false, false),
            ("bendahara", "  ", false, false),
        ];
        for (pembatal, pencatat, superadmin, ditolak) in kasus {
            assert_eq!(
                pembatal_ditolak(pembatal, pencatat, superadmin).is_some(),
                ditolak,
                "{pembatal}/{pencatat}/{superadmin}"
            );
        }
    }
}
