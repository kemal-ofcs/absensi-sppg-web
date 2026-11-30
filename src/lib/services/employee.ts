import "server-only";

import type { InStatement } from "@libsql/client";
import { formatTanggalOperasional } from "@/lib/attendance/time-policy";
import { db, ensureDbInitialized } from "@/lib/db";
import {
  type OrgKaryawan,
  orgDariDraft,
  orgStatements,
  tulisOrg,
} from "@/lib/services/hris";
import type { Executor } from "@/lib/services/inventory";
import {
  PESAN_SUDAH_KELUAR,
  TANGGAL_SELESAI_KELUAR_SQL,
} from "@/lib/validations/hr-keluar";
import {
  firstValidationMessage,
  validateEmployeeDates,
} from "@/lib/validations/stabilization";

export interface KaryawanInput {
  id_unik: string;
  kode_karyawan: string;
  nama: string;
  divisi: string;
  jabatan_status?: string;
  no_hp?: string;
  lp: "L" | "P";
  id_shift: number;
  status_aktif?: "Aktif" | "Nonaktif";
  tanggal_daftar?: string;
  catatan?: string;
  jenis_personil?: string;
  tanggal_mulai_aktif?: string;
  tanggal_selesai_aktif?: string;
  // Organisasi HRIS (v36). `""` = dikosongkan, absen = tidak diubah.
  id_cabang?: string;
  id_divisi?: string;
  id_jabatan?: string;
  id_atasan?: string;
}

export function generateRandomToken(length = 8): string {
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
  const random = new Uint32Array(length);
  crypto.getRandomValues(random);
  let token = "";
  for (let i = 0; i < length; i++) {
    token += chars.charAt(random[i] % chars.length);
  }
  return token;
}

export async function importKaryawanMassal(drafts: KaryawanInput[]) {
  await ensureDbInitialized();
  if (drafts.length === 0) return { sukses: true, berhasil: 0, dilewati: 0 };

  const ids = drafts.map((draft) => draft.id_unik);
  const codes = drafts.map((draft) => draft.kode_karyawan);
  const placeholders = drafts.map(() => "?").join(",");
  const existing = await db.execute({
    sql: `SELECT id_unik, kode_karyawan FROM master_data
      WHERE id_unik IN (${placeholders}) OR kode_karyawan IN (${placeholders});`,
    args: [...ids, ...codes],
  });
  const existingIds = new Set(existing.rows.map((row) => String(row.id_unik)));
  const existingCodes = new Set(
    existing.rows.map((row) => String(row.kode_karyawan)),
  );
  const belumAda = drafts.filter(
    (draft) =>
      !existingIds.has(draft.id_unik) &&
      !existingCodes.has(draft.kode_karyawan),
  );
  // Teks divisi/jabatan wajib dikenal master HRIS (Q-44), cermin Rust.
  const galat: string[] = [];
  const accepted: Array<KaryawanInput & { org: OrgKaryawan }> = [];
  const nowDate = formatTanggalOperasional(new Date());
  for (const draft of belumAda) {
    try {
      const rawDaftar = (draft.tanggal_daftar ?? "").trim();
      const rawMulai = (draft.tanggal_mulai_aktif ?? "").trim();
      const rawSelesai = (draft.tanggal_selesai_aktif ?? "").trim();
      const dateErr = firstValidationMessage(
        validateEmployeeDates({
          tanggal_daftar: rawDaftar,
          tanggal_mulai_aktif: rawMulai,
          tanggal_selesai_aktif: rawSelesai,
        }),
      );
      if (dateErr) throw new Error(dateErr);
      const resolvedDaftar =
        rawDaftar || (rawMulai && rawMulai < nowDate ? rawMulai : nowDate);
      const resolvedMulai = rawMulai || resolvedDaftar;
      const resolvedErr = firstValidationMessage(
        validateEmployeeDates({
          tanggal_daftar: resolvedDaftar,
          tanggal_mulai_aktif: resolvedMulai,
          tanggal_selesai_aktif: rawSelesai,
        }),
      );
      if (resolvedErr) throw new Error(resolvedErr);
      accepted.push({
        ...draft,
        tanggal_daftar: resolvedDaftar,
        tanggal_mulai_aktif: resolvedMulai,
        tanggal_selesai_aktif: rawSelesai,
        org: await orgDariDraft(db, "", { ...draft }),
      });
    } catch (error) {
      galat.push(
        `${draft.kode_karyawan}: ${error instanceof Error ? error.message : "Data tidak valid."}`,
      );
    }
  }
  const requestedShiftIds = [
    ...new Set(accepted.map((draft) => draft.id_shift)),
  ];
  if (requestedShiftIds.length > 0) {
    const shiftPlaceholders = requestedShiftIds.map(() => "?").join(",");
    const shifts = await db.execute({
      sql: `SELECT id_shift FROM tbl_shift WHERE id_shift IN (${shiftPlaceholders});`,
      args: requestedShiftIds,
    });
    const validShiftIds = new Set(
      shifts.rows.map((row) => Number(row.id_shift)),
    );
    const invalidShiftId = requestedShiftIds.find(
      (shiftId) => !validShiftIds.has(shiftId),
    );
    if (invalidShiftId !== undefined) {
      throw new Error(`Shift ID ${invalidShiftId} tidak tersedia.`);
    }
  }

  for (let offset = 0; offset < accepted.length; offset += 100) {
    const createdAtIso = new Date()
      .toISOString()
      .replace("T", " ")
      .slice(0, 19);
    const statements = accepted.slice(offset, offset + 100).flatMap((data) => {
      const token = generateRandomToken(10);
      const today = data.tanggal_daftar || formatTanggalOperasional(new Date());
      return [
        {
          sql: `INSERT INTO master_data (
            id_unik, kode_karyawan, nama, divisi, jabatan_status, no_hp, lp,
            id_shift, status_aktif, tanggal_daftar, catatan, token_absensi,
            qr_code, status_qr, jenis_personil, tanggal_mulai_aktif,
            tanggal_selesai_aktif, status_backup, created_at
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Generated', ?, ?, ?, 'NORMAL', ?);`,
          args: [
            data.id_unik,
            data.kode_karyawan,
            data.nama,
            data.org.divisi,
            data.org.jabatan_status || data.jabatan_status || "-",
            data.no_hp || "",
            data.lp,
            data.id_shift,
            data.status_aktif || "Aktif",
            today,
            data.catatan || "",
            token,
            `${data.id_unik}|${token}`,
            data.jenis_personil || "Pegawai",
            data.tanggal_mulai_aktif || today,
            data.tanggal_selesai_aktif || "",
            createdAtIso,
          ],
        },
        {
          sql: `INSERT INTO id_card
            (id_unik, nama, divisi, idcard_status, tanggal_generate)
            VALUES (?, ?, ?, 'Belum', ?);`,
          args: [data.id_unik, data.nama, data.org.divisi, today],
        },
        ...orgStatements(data.id_unik, data.org),
      ];
    });
    await db.batch(statements, "write");
  }

  return {
    sukses: true,
    berhasil: accepted.length,
    dilewati: drafts.length - accepted.length,
    galat,
  };
}

export async function getDaftarKaryawan(filter?: {
  search?: string;
  divisi?: string;
  status_aktif?: string;
  id_cabang?: string;
  jenis_personil?: string;
  id_shift?: number;
  status_backup?: string;
}) {
  await ensureDbInitialized();

  let query = `
    SELECT
      m.id_unik, m.kode_karyawan, m.nama, m.divisi, m.jabatan_status,
      m.no_hp, m.lp, m.id_shift, m.status_aktif, m.tanggal_daftar,
      m.catatan, m.status_qr, m.jenis_personil, m.tanggal_mulai_aktif,
      m.tanggal_selesai_aktif, m.status_backup, s.nama_shift,
      m.id_cabang, m.id_divisi, m.id_jabatan, m.id_atasan, m.id_keluar,
      m.created_at,
      EXISTS (SELECT 1 FROM hr_kontrak k WHERE k.id_karyawan = m.id_unik AND k.jenis <> 'Pembatalan') AS punya_kontrak,
      c.idcard_status, c.idcard_pdf_url, c.link_qr_png
    FROM master_data m
    LEFT JOIN tbl_shift s ON m.id_shift = s.id_shift
    LEFT JOIN id_card c ON m.id_unik = c.id_unik
    WHERE 1=1
  `;
  const params: (string | number | boolean | null)[] = [];

  if (filter?.search) {
    query +=
      " AND (m.nama LIKE ? OR m.kode_karyawan LIKE ? OR m.id_unik LIKE ? OR m.divisi LIKE ?)";
    const s = `%${filter.search}%`;
    params.push(s, s, s, s);
  }

  if (filter?.divisi) {
    query += " AND m.divisi = ?";
    params.push(filter.divisi);
  }

  if (filter?.status_aktif) {
    query += " AND m.status_aktif = ?";
    params.push(filter.status_aktif);
  }

  if (filter?.id_cabang) {
    query += " AND m.id_cabang = ?";
    params.push(filter.id_cabang);
  }

  if (filter?.jenis_personil) {
    query += " AND LOWER(COALESCE(m.jenis_personil, '')) = LOWER(?)";
    params.push(filter.jenis_personil);
  }

  if (filter?.id_shift && filter.id_shift > 0) {
    query += " AND m.id_shift = ?";
    params.push(filter.id_shift);
  }

  if (filter?.status_backup) {
    query += " AND m.status_backup = ?";
    params.push(filter.status_backup);
  }

  query += ` ORDER BY COALESCE(
    NULLIF(m.created_at, ''),
    CASE
      WHEN m.tanggal_daftar IS NOT NULL AND m.tanggal_daftar <> ''
      THEN m.tanggal_daftar || ' 00:00:00'
      ELSE ''
    END
  ) DESC, m.nama ASC;`;

  const res = await db.execute({ sql: query, args: params });
  return res.rows as unknown as Record<string, unknown>[];
}

export async function getKaryawanById(id_unik: string) {
  await ensureDbInitialized();

  const res = await db.execute({
    sql: `
      SELECT
        m.id_unik, m.kode_karyawan, m.nama, m.divisi, m.jabatan_status,
        m.no_hp, m.lp, m.id_shift, m.status_aktif, m.tanggal_daftar,
        m.catatan, m.status_qr, m.jenis_personil, m.tanggal_mulai_aktif,
        m.tanggal_selesai_aktif, m.status_backup, s.nama_shift,
        m.id_cabang, m.id_divisi, m.id_jabatan, m.id_atasan,
        EXISTS (SELECT 1 FROM hr_kontrak k WHERE k.id_karyawan = m.id_unik AND k.jenis <> 'Pembatalan') AS punya_kontrak,
        c.idcard_status, c.idcard_pdf_url, c.link_qr_png,
        c.idcard_last_generate
      FROM master_data m
      LEFT JOIN tbl_shift s ON m.id_shift = s.id_shift
      LEFT JOIN id_card c ON m.id_unik = c.id_unik
      WHERE m.id_unik = ? OR m.kode_karyawan = ? LIMIT 1;
    `,
    args: [id_unik, id_unik],
  });

  return res.rows[0]
    ? (res.rows[0] as unknown as Record<string, unknown>)
    : null;
}

export async function tambahKaryawan(data: KaryawanInput) {
  await ensureDbInitialized();
  const { statements, tokenAbsensi } = await susunTambahKaryawan(db, data);
  // Satu batch: master_data, id_card, dan organisasi tidak pernah setengah jadi.
  await db.batch(statements, "write");
  return { sukses: true, id_unik: data.id_unik, token_absensi: tokenAbsensi };
}

/**
 * Statement tambah karyawan tanpa menjalankannya, supaya Jadikan karyawan
 * (fase 7) bisa menulisnya di transaksi yang sama dengan klaim pelamar dan
 * kontrak pertama. Token dan QR `id|token` hanya dibuat di sini (aturan 31).
 */
export async function susunTambahKaryawan(
  ex: Executor,
  data: KaryawanInput,
): Promise<{ statements: InStatement[]; tokenAbsensi: string }> {
  const rawDaftar = (data.tanggal_daftar ?? "").trim();
  const rawMulai = (data.tanggal_mulai_aktif ?? "").trim();
  const rawSelesai = (data.tanggal_selesai_aktif ?? "").trim();
  const rawErr = firstValidationMessage(
    validateEmployeeDates({
      tanggal_daftar: rawDaftar,
      tanggal_mulai_aktif: rawMulai,
      tanggal_selesai_aktif: rawSelesai,
    }),
  );
  if (rawErr) throw new Error(rawErr);

  const tokenAbsensi = generateRandomToken(10);
  const qrCodePayload = `${data.id_unik}|${tokenAbsensi}`;
  const nowDate = formatTanggalOperasional(new Date());
  const today =
    rawDaftar || (rawMulai && rawMulai < nowDate ? rawMulai : nowDate);
  const startDate = rawMulai || today;
  const resolvedErr = firstValidationMessage(
    validateEmployeeDates({
      tanggal_daftar: today,
      tanggal_mulai_aktif: startDate,
      tanggal_selesai_aktif: rawSelesai,
    }),
  );
  if (resolvedErr) throw new Error(resolvedErr);
  const createdAtIso = new Date().toISOString().replace("T", " ").slice(0, 19);
  // Divisi/jabatan/cabang/atasan dipetakan ke master HRIS (v36).
  const org = await orgDariDraft(ex, "", { ...data });
  const statements: InStatement[] = [];

  // 1. Insert ke master_data
  statements.push({
    sql: `
      INSERT INTO master_data (
        id_unik, kode_karyawan, nama, divisi, jabatan_status, no_hp, lp,
        id_shift, status_aktif, tanggal_daftar, catatan, token_absensi, qr_code,
        status_qr, jenis_personil, tanggal_mulai_aktif, tanggal_selesai_aktif,
        status_backup, created_at
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'Generated', ?, ?, ?, 'NORMAL', ?);
    `,
    args: [
      data.id_unik,
      data.kode_karyawan,
      data.nama,
      org.divisi,
      org.jabatan_status || data.jabatan_status || "-",
      data.no_hp || "",
      data.lp,
      data.id_shift,
      data.status_aktif || "Aktif",
      today,
      data.catatan || "",
      tokenAbsensi,
      qrCodePayload,
      data.jenis_personil || "Pegawai",
      startDate,
      rawSelesai,
      createdAtIso,
    ],
  });

  // 2. Insert record ke id_card
  statements.push({
    sql: `
      INSERT INTO id_card (id_unik, nama, divisi, idcard_status, tanggal_generate)
      SELECT ?, ?, ?, 'Belum', ?
      WHERE NOT EXISTS (SELECT 1 FROM id_card WHERE id_unik = ?);
    `,
    args: [data.id_unik, data.nama, org.divisi, today, data.id_unik],
  });
  statements.push(...orgStatements(data.id_unik, org));
  return { statements, tokenAbsensi };
}

/**
 * Selama `id_keluar` terisi (keluar berlaku), karyawan tidak bisa diaktifkan
 * dari halaman Karyawan (§20.4). Cermin `tolak_bila_keluar`.
 */
async function tolakBilaKeluar(id_unik: string) {
  const res = await db.execute({
    sql: "SELECT 1 FROM master_data WHERE id_unik = ? AND COALESCE(id_keluar, '') <> '';",
    args: [id_unik],
  });
  if (res.rows.length > 0) throw new Error(PESAN_SUDAH_KELUAR);
}

export async function updateKaryawan(
  id_unik: string,
  data: Partial<KaryawanInput>,
) {
  await ensureDbInitialized();
  if (data.status_aktif === "Aktif") await tolakBilaKeluar(id_unik);
  if (
    data.tanggal_daftar !== undefined ||
    data.tanggal_mulai_aktif !== undefined ||
    data.tanggal_selesai_aktif !== undefined
  ) {
    const current = await db.execute({
      sql: "SELECT COALESCE(tanggal_daftar, '') AS tanggal_daftar, COALESCE(tanggal_mulai_aktif, '') AS tanggal_mulai_aktif, COALESCE(tanggal_selesai_aktif, '') AS tanggal_selesai_aktif FROM master_data WHERE id_unik = ? LIMIT 1;",
      args: [id_unik],
    });
    const curRow = current.rows[0];
    const effDaftar =
      data.tanggal_daftar && data.tanggal_daftar.trim() !== ""
        ? data.tanggal_daftar.trim()
        : String(curRow?.tanggal_daftar ?? "");
    const effMulai =
      data.tanggal_mulai_aktif !== undefined
        ? data.tanggal_mulai_aktif.trim()
        : String(curRow?.tanggal_mulai_aktif ?? "");
    const effSelesai =
      data.tanggal_selesai_aktif !== undefined
        ? data.tanggal_selesai_aktif.trim()
        : String(curRow?.tanggal_selesai_aktif ?? "");
    const dateErr = firstValidationMessage(
      validateEmployeeDates({
        tanggal_daftar: effDaftar,
        tanggal_mulai_aktif: effMulai,
        tanggal_selesai_aktif: effSelesai,
      }),
    );
    if (dateErr) throw new Error(dateErr);
  }
  // Divisi/jabatan/cabang/atasan dipetakan ke master HRIS (v36); teks
  // divisi/jabatan selalu nama master sekarang.
  const org = await orgDariDraft(db, id_unik, { ...data });
  data = { ...data, divisi: org.divisi };
  if (org.jabatan_status) data.jabatan_status = org.jabatan_status;

  const updates: string[] = [];
  const args: (string | number | boolean | null)[] = [];

  if (data.kode_karyawan !== undefined) {
    updates.push("kode_karyawan = ?");
    args.push(data.kode_karyawan);
  }
  if (data.nama !== undefined) {
    updates.push("nama = ?");
    args.push(data.nama);
  }
  if (data.divisi !== undefined) {
    updates.push("divisi = ?");
    args.push(data.divisi);
  }
  if (data.jabatan_status !== undefined) {
    updates.push("jabatan_status = ?");
    args.push(data.jabatan_status);
  }
  if (data.no_hp !== undefined) {
    updates.push("no_hp = ?");
    args.push(data.no_hp);
  }
  if (data.lp !== undefined) {
    updates.push("lp = ?");
    args.push(data.lp);
  }
  if (data.id_shift !== undefined) {
    updates.push("id_shift = ?");
    args.push(data.id_shift);
  }
  if (data.status_aktif !== undefined) {
    updates.push("status_aktif = ?");
    args.push(data.status_aktif);
  }
  if (data.catatan !== undefined) {
    updates.push("catatan = ?");
    args.push(data.catatan);
  }
  if (data.jenis_personil !== undefined) {
    updates.push("jenis_personil = ?");
    args.push(data.jenis_personil);
  }
  if (data.tanggal_mulai_aktif !== undefined) {
    updates.push("tanggal_mulai_aktif = ?");
    args.push(data.tanggal_mulai_aktif);
  }
  if (data.tanggal_selesai_aktif !== undefined) {
    updates.push(
      `tanggal_selesai_aktif = ${TANGGAL_SELESAI_KELUAR_SQL.replace("{baru}", "?")}`,
    );
    args.push(data.tanggal_selesai_aktif);
  }
  // Tanggal Mulai Masuk. String kosong diabaikan agar form yang mengirim
  // nilai kosong tidak menghapus tanggal pendaftaran yang sudah ada.
  if (data.tanggal_daftar) {
    updates.push("tanggal_daftar = ?");
    args.push(data.tanggal_daftar);
  }

  if (updates.length > 0) {
    args.push(id_unik);
    await db.execute({
      sql: `UPDATE master_data SET ${updates.join(", ")} WHERE id_unik = ?;`,
      args,
    });
    await tulisOrg(db, id_unik, org);

    // Update nama & divisi di id_card, absensi_harian, log_scan, dan backup_karyawan
    if (data.nama || data.divisi) {
      const idCardUpdates: string[] = [];
      const idCardArgs: (string | number | boolean | null)[] = [];
      if (data.nama) {
        idCardUpdates.push("nama = ?");
        idCardArgs.push(data.nama);
      }
      if (data.divisi) {
        idCardUpdates.push("divisi = ?");
        idCardArgs.push(data.divisi);
      }
      idCardArgs.push(id_unik);
      await db.execute({
        sql: `UPDATE id_card SET ${idCardUpdates.join(", ")} WHERE id_unik = ?;`,
        args: idCardArgs,
      });

      // Update absensi_harian
      if (data.nama && data.divisi) {
        await db.execute({
          sql: "UPDATE absensi_harian SET nama = ?, kelas_divisi = ? WHERE id_karyawan = ?;",
          args: [data.nama, data.divisi, id_unik],
        });
      } else if (data.nama) {
        await db.execute({
          sql: "UPDATE absensi_harian SET nama = ? WHERE id_karyawan = ?;",
          args: [data.nama, id_unik],
        });
      } else if (data.divisi) {
        await db.execute({
          sql: "UPDATE absensi_harian SET kelas_divisi = ? WHERE id_karyawan = ?;",
          args: [data.divisi, id_unik],
        });
      }

      // Update log_scan
      if (data.nama && data.divisi) {
        await db.execute({
          sql: "UPDATE log_scan SET nama = ?, divisi = ? WHERE id_karyawan = ?;",
          args: [data.nama, data.divisi, id_unik],
        });
      } else if (data.nama) {
        await db.execute({
          sql: "UPDATE log_scan SET nama = ? WHERE id_karyawan = ?;",
          args: [data.nama, id_unik],
        });
      } else if (data.divisi) {
        await db.execute({
          sql: "UPDATE log_scan SET divisi = ? WHERE id_karyawan = ?;",
          args: [data.divisi, id_unik],
        });
      }

      // Update backup_karyawan
      if (data.nama && data.divisi) {
        await db.execute({
          sql: "UPDATE backup_karyawan SET nama_karyawan_pengganti = ?, divisi_pengganti = ? WHERE id_karyawan_pengganti = ?;",
          args: [data.nama, data.divisi, id_unik],
        });
        await db.execute({
          sql: "UPDATE backup_karyawan SET nama_karyawan_asal = ?, divisi_asal = ? WHERE id_karyawan_asal = ?;",
          args: [data.nama, data.divisi, id_unik],
        });
      } else if (data.nama) {
        await db.execute({
          sql: "UPDATE backup_karyawan SET nama_karyawan_pengganti = ? WHERE id_karyawan_pengganti = ?;",
          args: [data.nama, id_unik],
        });
        await db.execute({
          sql: "UPDATE backup_karyawan SET nama_karyawan_asal = ? WHERE id_karyawan_asal = ?;",
          args: [data.nama, id_unik],
        });
      } else if (data.divisi) {
        await db.execute({
          sql: "UPDATE backup_karyawan SET divisi_pengganti = ? WHERE id_karyawan_pengganti = ?;",
          args: [data.divisi, id_unik],
        });
        await db.execute({
          sql: "UPDATE backup_karyawan SET divisi_asal = ? WHERE id_karyawan_asal = ?;",
          args: [data.divisi, id_unik],
        });
      }

      // Update koreksi_admin
      if (data.nama && data.divisi) {
        await db.execute({
          sql: "UPDATE koreksi_admin SET nama = ?, divisi = ? WHERE id_karyawan = ?;",
          args: [data.nama, data.divisi, id_unik],
        });
      } else if (data.nama) {
        await db.execute({
          sql: "UPDATE koreksi_admin SET nama = ? WHERE id_karyawan = ?;",
          args: [data.nama, id_unik],
        });
      } else if (data.divisi) {
        await db.execute({
          sql: "UPDATE koreksi_admin SET divisi = ? WHERE id_karyawan = ?;",
          args: [data.divisi, id_unik],
        });
      }
    }
  }

  return { sukses: true };
}

export async function toggleStatusKaryawan(
  id_unik: string,
  status_aktif: "Aktif" | "Nonaktif",
) {
  await ensureDbInitialized();
  if (status_aktif === "Aktif") await tolakBilaKeluar(id_unik);

  await db.execute({
    sql: "UPDATE master_data SET status_aktif = ? WHERE id_unik = ?;",
    args: [status_aktif, id_unik],
  });

  return { sukses: true };
}

export async function generateTokenMassal() {
  await ensureDbInitialized();

  const listRes = await db.execute(
    "SELECT id_unik, token_absensi FROM master_data WHERE token_absensi IS NULL OR token_absensi = '' OR qr_code IS NULL OR qr_code = '' OR status_qr != 'Generated' OR status_qr IS NULL;",
  );

  let updatedCount = 0;
  for (const row of listRes.rows) {
    const id = String(row.id_unik);
    const token = generateRandomToken(10);
    const qrPayload = `${id}|${token}`;

    await db.execute({
      sql: "UPDATE master_data SET token_absensi = ?, qr_code = ?, status_qr = 'Generated' WHERE id_unik = ?;",
      args: [token, qrPayload, id],
    });
    updatedCount++;
  }

  return { sukses: true, total_generated: updatedCount };
}

/**
 * Ganti token kartu satu personil (kartu hilang atau terfoto, T-08/T-16).
 * Padanan `rotate_employee_token` di `operational.rs`.
 */
export async function gantiTokenKartu(idUnik: string) {
  await ensureDbInitialized();
  const id = idUnik.trim();
  const ada = await db.execute({
    sql: "SELECT 1 FROM master_data WHERE id_unik = ? LIMIT 1;",
    args: [id],
  });
  if (!id || ada.rows.length === 0) {
    throw new Error("Personil tidak ditemukan.");
  }
  const token = generateRandomToken(10);
  const qrCode = `${id}|${token}`;
  await db.execute({
    sql: "UPDATE master_data SET token_absensi = ?, qr_code = ?, status_qr = 'Generated' WHERE id_unik = ?;",
    args: [token, qrCode, id],
  });
  return { sukses: true as const, id_unik: id, qr_code: qrCode };
}
