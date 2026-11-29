import { describe, expect, test } from "bun:test";
import { canAccessArea } from "@/lib/auth/access";
import { employeeQrPayload } from "@/lib/client/qr-code";
import { validateGeofenceSettings } from "@/lib/validations/geofence";
import { parseQrToken } from "@/lib/validations/scanner";
import {
  createEmployeeIdentifiers,
  firstValidationMessage,
  isValidCalendarDate,
  isValidTime,
  validateEmployeeDates,
  validateEmployeeDraft,
  validateShiftDraft,
} from "./stabilization";

describe("temporary access guard", () => {
  test("membatasi area sensitif untuk role non-Admin", () => {
    const admin = {
      isSuperadmin: false,
      permissions: ["branding.manage", "employees.view"] as const,
    };
    const scanner = {
      isSuperadmin: false,
      permissions: ["scanner.use"] as const,
    };
    expect(canAccessArea(admin, "settings")).toBe(true);
    expect(canAccessArea(scanner, "settings")).toBe(false);
    expect(canAccessArea(scanner, "karyawan")).toBe(false);
    expect(canAccessArea(scanner, "scanner")).toBe(true);
    expect(
      canAccessArea({ isSuperadmin: true, permissions: [] }, "operators"),
    ).toBe(true);
  });
});

describe("employee stabilization", () => {
  test("membuat identitas stabil dari UUID", () => {
    expect(
      createEmployeeIdentifiers("123e4567-e89b-12d3-a456-426614174000"),
    ).toEqual({
      idUnik: "EMP_123E4567E89B",
      kodeKaryawan: "K14174000",
    });
  });

  test("menolak draft karyawan yang belum lengkap", () => {
    const errors = validateEmployeeDraft({
      id_unik: "",
      kode_karyawan: "",
      nama: "A",
      divisi: "",
      id_shift: 0,
    });

    expect(Object.keys(errors)).toHaveLength(5);
    expect(firstValidationMessage(errors)).toBe("ID unik wajib diisi.");
  });

  // Vektor kembar `urutan_tanggal_karyawan_dan_urut_terbaru_di_atas` di `operational.rs`.
  test("memvalidasi kalender dan urutan tanggal daftar <= mulai aktif <= selesai aktif", () => {
    expect(isValidCalendarDate("2024-02-29")).toBe(true);
    expect(isValidCalendarDate("2026-02-30")).toBe(false);
    expect(isValidCalendarDate("2026-13-01")).toBe(false);

    expect(
      validateEmployeeDates({
        tanggal_daftar: "2026-01-01",
        tanggal_mulai_aktif: "2026-01-01",
        tanggal_selesai_aktif: "2026-01-01",
      }),
    ).toEqual({});
    expect(
      validateEmployeeDates({
        tanggal_daftar: "2026-01-01",
        tanggal_mulai_aktif: "2026-01-10",
        tanggal_selesai_aktif: "2026-12-31",
      }),
    ).toEqual({});

    const tmtSebelumDaftar = validateEmployeeDates({
      tanggal_daftar: "2026-05-10",
      tanggal_mulai_aktif: "2026-05-01",
    });
    expect(tmtSebelumDaftar.tanggal_mulai_aktif).toBeDefined();

    const selesaiSebelumMulai = validateEmployeeDates({
      tanggal_daftar: "2026-01-01",
      tanggal_mulai_aktif: "2026-06-01",
      tanggal_selesai_aktif: "2026-05-31",
    });
    expect(selesaiSebelumMulai.tanggal_selesai_aktif).toBeDefined();

    const selesaiSebelumDaftar = validateEmployeeDates({
      tanggal_daftar: "2026-06-01",
      tanggal_selesai_aktif: "2026-05-01",
    });
    expect(selesaiSebelumDaftar.tanggal_selesai_aktif).toBeDefined();

    const tanggalTidakValid = validateEmployeeDates({
      tanggal_daftar: "2026-02-30",
    });
    expect(tanggalTidakValid.tanggal_daftar).toBeDefined();
  });
});

describe("shift stabilization", () => {
  test("memvalidasi jam 24 jam", () => {
    expect(isValidTime("07:30")).toBe(true);
    expect(isValidTime("24:00")).toBe(false);
    expect(isValidTime("7:30")).toBe(false);
  });

  test("menolak nilai shift yang tidak aman", () => {
    const errors = validateShiftDraft({
      kode_shift: 0,
      nama_shift: "",
      jam_masuk: "25:00",
      jam_pulang: "25:00",
      toleransi_masuk_menit: -1,
      jam_kerja_normal_menit: 0,
      istirahat_menit: 1500,
    });

    expect(Object.keys(errors)).toHaveLength(7);
  });
});

describe("QR payload", () => {
  test("hanya menerima payload ID dan token QR", () => {
    expect(parseQrToken("EMP_ABC123|TOKEN-QR-01")).toEqual({
      valid: true,
      pesan: "QR Valid.",
      idUnik: "EMP_ABC123",
      token: "TOKEN-QR-01",
    });
    expect(parseQrToken("EMP_ABC123").valid).toBe(false);
    expect(parseQrToken("").valid).toBe(false);
  });

  test("membentuk payload untuk data lama yang hanya memiliki token", () => {
    expect(
      employeeQrPayload({ id_unik: "EMP_LAMA", token_absensi: "TOKEN123" }),
    ).toBe("EMP_LAMA|TOKEN123");
    expect(employeeQrPayload({ id_unik: "EMP_TANPA_TOKEN" })).toBe("");
  });
});

describe("geofencing", () => {
  test("memvalidasi koordinat dan radius kantor", () => {
    expect(
      validateGeofenceSettings({
        enabled: true,
        latitude: -6.2,
        longitude: 106.8,
        radiusMeter: 100,
      }),
    ).toEqual({});
    expect(
      validateGeofenceSettings({
        enabled: true,
        latitude: 0,
        longitude: 0,
        radiusMeter: 5,
      }),
    ).toEqual({
      latitude: "Tentukan koordinat kantor sebelum geofencing diaktifkan.",
      radiusMeter: "Radius wajib berupa angka bulat antara 10-10.000 meter.",
    });
  });
});
