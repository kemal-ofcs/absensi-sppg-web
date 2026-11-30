import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  PENCATAT_BAYAR_CICILAN_SQL,
  PENCATAT_BAYAR_REIMBURSE_SQL,
  PENCATAT_BAYAR_UPAH_SQL,
  PENCATAT_MUTASI_INVENTARIS_SQL,
  PESAN_BATAL_SENDIRI,
  pembatalDitolak,
} from "./pemisahan-tugas";

// Vektor kembar `pembatal_ditolak_kembar` di `pemisahan_tugas.rs` (T-39).
describe("pembatalDitolak", () => {
  const kasus: Array<[string, string, boolean, boolean]> = [
    // pembatal, pencatat, superadmin, ditolak
    ["bendahara", "kepala-gudang", false, false],
    ["bendahara", "bendahara", false, true],
    [" Bendahara ", "bendahara", false, true],
    ["bendahara", "BENDAHARA ", false, true],
    ["bendahara", "bendahara", true, false],
    ["bendahara", "", false, false],
    ["bendahara", "  ", false, false],
  ];
  for (const [pembatal, pencatat, superadmin, ditolak] of kasus) {
    test(`${pembatal}/${pencatat}/${superadmin}`, () => {
      expect(pembatalDitolak({ pembatal, pencatat, superadmin })).toBe(
        ditolak ? PESAN_BATAL_SENDIRI : null,
      );
    });
  }
});

// Salinan Mobile tidak membawa berkas Rust desktop; di sana dilewati.
let rust = "";
try {
  rust = readFileSync(
    join(import.meta.dir, "../../../src-tauri/src/desktop/pemisahan_tugas.rs"),
    "utf8",
  );
} catch {
  rust = "";
}

describe("kembaran Rust", () => {
  test.skipIf(!rust)("pesan dan SQL dieja sama persis", () => {
    for (const teks of [
      PESAN_BATAL_SENDIRI,
      PENCATAT_BAYAR_CICILAN_SQL,
      PENCATAT_MUTASI_INVENTARIS_SQL,
      PENCATAT_BAYAR_UPAH_SQL,
      PENCATAT_BAYAR_REIMBURSE_SQL,
    ]) {
      expect(rust).toContain(`"${teks}"`);
    }
  });
});
