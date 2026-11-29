import type { KaryawanInput } from "@/lib/gateways/employee";

interface EmployeeDraft {
  divisi: string;
  id_shift: number;
  id_unik: string;
  kode_karyawan: string;
  nama: string;
  tanggal_daftar?: string;
  tanggal_mulai_aktif?: string;
  tanggal_selesai_aktif?: string;
}

export function isValidCalendarDate(value: string): boolean {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
  const parsed = new Date(`${value}T00:00:00Z`);
  return (
    !Number.isNaN(parsed.getTime()) &&
    parsed.toISOString().slice(0, 10) === value
  );
}

/**
 * Validasi urutan tanggal karyawan: `tanggal_daftar <= tanggal_mulai_aktif <= tanggal_selesai_aktif`.
 * Cerminan `periksa_urutan_tanggal_karyawan` di `operational.rs`.
 */
export function validateEmployeeDates(dates: {
  tanggal_daftar?: string;
  tanggal_mulai_aktif?: string;
  tanggal_selesai_aktif?: string;
}): Record<string, string> {
  const errors: Record<string, string> = {};
  const daftar = (dates.tanggal_daftar ?? "").trim();
  const mulai = (dates.tanggal_mulai_aktif ?? "").trim();
  const selesai = (dates.tanggal_selesai_aktif ?? "").trim();

  if (daftar && !isValidCalendarDate(daftar)) {
    errors.tanggal_daftar =
      "Tanggal Masuk harus berformat tanggal YYYY-MM-DD yang valid.";
  }
  if (mulai && !isValidCalendarDate(mulai)) {
    errors.tanggal_mulai_aktif =
      "Tanggal Mulai Aktif harus berformat tanggal YYYY-MM-DD yang valid.";
  }
  if (selesai && !isValidCalendarDate(selesai)) {
    errors.tanggal_selesai_aktif =
      "Tanggal Selesai Aktif harus berformat tanggal YYYY-MM-DD yang valid.";
  }
  if (
    daftar &&
    mulai &&
    !errors.tanggal_daftar &&
    !errors.tanggal_mulai_aktif &&
    daftar > mulai
  ) {
    errors.tanggal_mulai_aktif =
      "Tanggal Masuk tidak boleh lebih besar dari Tanggal Mulai Aktif.";
  }
  if (
    mulai &&
    selesai &&
    !errors.tanggal_mulai_aktif &&
    !errors.tanggal_selesai_aktif &&
    mulai > selesai
  ) {
    errors.tanggal_selesai_aktif =
      "Tanggal Mulai Aktif tidak boleh lebih besar dari Tanggal Selesai Aktif.";
  } else if (
    daftar &&
    selesai &&
    !errors.tanggal_daftar &&
    !errors.tanggal_selesai_aktif &&
    daftar > selesai
  ) {
    errors.tanggal_selesai_aktif =
      "Tanggal Masuk tidak boleh lebih besar dari Tanggal Selesai Aktif.";
  }
  return errors;
}

interface ShiftDraft {
  kode_shift: number;
  nama_shift: string;
  jam_masuk: string;
  jam_pulang: string;
  awal_absen_menit?: number;
  batas_masuk_menit?: number;
  toleransi_masuk_menit?: number;
  jam_kerja_normal_menit?: number;
  istirahat_menit?: number;
  batas_pulang_menit?: number;
  offset_istirahat_mulai?: number;
  offset_generate_alfa?: number;
  buffer_shift_malam_menit?: number;
  izinkan_multi_sesi?: number | boolean;
  shift_lanjutan_id?: number;
}

export function createEmployeeIdentifiers(uuid: string) {
  const compactUuid = uuid.replace(/[^a-z0-9]/gi, "").toUpperCase();
  if (compactUuid.length < 12) {
    throw new Error("UUID tidak valid untuk membuat identitas karyawan.");
  }

  return {
    idUnik: `EMP_${compactUuid.slice(0, 12)}`,
    kodeKaryawan: `K${compactUuid.slice(-8)}`,
  };
}

/**
 * Draft edit dari satu baris daftar, dipakai form Edit dan Ubah massal.
 * `update_employee` (Rust) mengosongkan No. HP, catatan, dan tanggal aktif yang tidak dikirim.
 */
export function draftKaryawanDariBaris(
  row: Record<string, unknown>,
): KaryawanInput {
  return {
    id_unik: String(row.id_unik),
    kode_karyawan: String(row.kode_karyawan || ""),
    nama: String(row.nama || ""),
    divisi: String(row.divisi || "Operational"),
    jabatan_status: String(row.jabatan_status || "Staff"),
    no_hp: String(row.no_hp || ""),
    lp: (row.lp as "L" | "P") || "L",
    id_shift: Number(row.id_shift || 1),
    status_aktif: (row.status_aktif as "Aktif" | "Nonaktif") || "Aktif",
    tanggal_daftar: String(row.tanggal_daftar || ""),
    catatan: String(row.catatan || ""),
    jenis_personil: String(row.jenis_personil || "Pegawai"),
    tanggal_mulai_aktif: String(row.tanggal_mulai_aktif || ""),
    tanggal_selesai_aktif: String(row.tanggal_selesai_aktif || ""),
    // Organisasi HRIS (v36): hanya dibawa bila terisi. Kunci kosong berarti
    // "dikosongkan", jadi tidak boleh lahir dari baris yang belum dipetakan.
    ...(row.id_cabang ? { id_cabang: String(row.id_cabang) } : {}),
    ...(row.id_divisi ? { id_divisi: String(row.id_divisi) } : {}),
    ...(row.id_jabatan ? { id_jabatan: String(row.id_jabatan) } : {}),
    ...(row.id_atasan ? { id_atasan: String(row.id_atasan) } : {}),
  };
}

export function validateEmployeeDraft(data: EmployeeDraft) {
  const errors: Record<string, string> = {};

  if (!data.id_unik.trim()) errors.id_unik = "ID unik wajib diisi.";
  if (!data.kode_karyawan.trim()) {
    errors.kode_karyawan = "Kode karyawan wajib diisi.";
  }
  if (data.nama.trim().length < 2) {
    errors.nama = "Nama karyawan minimal 2 karakter.";
  }
  if (!data.divisi.trim()) errors.divisi = "Divisi wajib diisi.";
  if (!Number.isInteger(data.id_shift) || data.id_shift < 1) {
    errors.id_shift = "Pilih shift kerja yang valid.";
  }

  Object.assign(errors, validateEmployeeDates(data));

  return errors;
}

export function isValidTime(value: string) {
  return /^(?:[01]\d|2[0-3]):[0-5]\d$/.test(value);
}

export function validateShiftDraft(data: ShiftDraft) {
  const errors: Record<string, string> = {};

  if (!Number.isInteger(data.kode_shift) || data.kode_shift < 1) {
    errors.kode_shift = "Kode shift harus berupa angka positif.";
  }

  if (data.nama_shift.trim().length < 2) {
    errors.nama_shift = "Nama shift minimal 2 karakter.";
  }
  if (!isValidTime(data.jam_masuk)) {
    errors.jam_masuk = "Gunakan format jam 24 jam, misalnya 07:00.";
  }
  if (!isValidTime(data.jam_pulang)) {
    errors.jam_pulang = "Gunakan format jam 24 jam, misalnya 15:00.";
  }
  if (
    isValidTime(data.jam_masuk) &&
    isValidTime(data.jam_pulang) &&
    data.jam_masuk === data.jam_pulang
  ) {
    errors.jam_pulang = "Jam pulang harus berbeda dari jam masuk.";
  }

  const numericRules: Array<
    [
      keyof Pick<
        ShiftDraft,
        | "awal_absen_menit"
        | "batas_masuk_menit"
        | "toleransi_masuk_menit"
        | "jam_kerja_normal_menit"
        | "istirahat_menit"
        | "batas_pulang_menit"
        | "offset_istirahat_mulai"
        | "offset_generate_alfa"
        | "buffer_shift_malam_menit"
      >,
      number,
      number,
      string,
    ]
  > = [
    ["awal_absen_menit", 0, 1440, "Awal Absen"],
    ["batas_masuk_menit", 0, 1440, "Batas Masuk"],
    ["toleransi_masuk_menit", 0, 1440, "Toleransi Terlambat"],
    ["jam_kerja_normal_menit", 1, 1440, "Durasi Kerja Normal"],
    ["istirahat_menit", 0, 1440, "Durasi Istirahat"],
    ["batas_pulang_menit", 0, 1440, "Batas Pulang"],
    ["offset_istirahat_mulai", 0, 1440, "Offset Istirahat Mulai"],
    ["offset_generate_alfa", 0, 1440, "Offset Generate Alfa"],
    ["buffer_shift_malam_menit", 0, 1440, "Buffer Deteksi Shift Malam"],
  ];

  for (const [field, minimum, maximum, label] of numericRules) {
    const value = data[field];
    if (
      value !== undefined &&
      (!Number.isFinite(value) || value < minimum || value > maximum)
    ) {
      errors[field] = `${label} harus antara ${minimum} dan ${maximum} menit.`;
    }
  }

  return errors;
}

export function firstValidationMessage(errors: Record<string, string>) {
  return Object.values(errors)[0] ?? null;
}
