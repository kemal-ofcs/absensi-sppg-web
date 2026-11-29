import type { NextRequest } from "next/server";
import { z } from "zod";
import {
  DAILY_RATE_MAX,
  DAILY_RATE_MIN,
  PTKP_STATUSES,
  SALARY_TYPES,
} from "@/lib/constants/payroll";
import { requireWebPermission } from "@/lib/server/auth/authorize";
import {
  ensureServerDatabaseInitialized,
  getServerDatabase,
} from "@/lib/server/db";
import {
  ApiRequestError,
  noStoreJson,
  readJsonBody,
  toApiErrorResponse,
} from "@/lib/server/http/api-response";
import { assertSameOriginMutation } from "@/lib/server/http/request-security";
import { isValidCalendarDate } from "@/lib/validations/stabilization";

export const runtime = "nodejs";

const bulkSalarySchema = z
  .object({
    salary_type: z.enum(SALARY_TYPES).default("HOURLY"),
    rate_per_hour: z.number().int().min(0).default(0),
    daily_rate: z.number().int().min(0).default(0),
    ptkp_status: z.string().trim().max(16).default(""),
    effective_date: z
      .string()
      .trim()
      .refine(
        isValidCalendarDate,
        "Tanggal berlaku harus berformat YYYY-MM-DD.",
      ),
    jenis_personil: z.string().trim().max(64).nullish(),
    divisi: z.string().trim().max(128).nullish(),
    id_cabang: z.string().trim().max(160).nullish(),
    overwrite_existing: z.boolean().default(false),
  })
  .strict()
  .superRefine((input, ctx) => {
    const ptkp = input.ptkp_status.toUpperCase();
    if (ptkp !== "" && !(PTKP_STATUSES as readonly string[]).includes(ptkp)) {
      ctx.addIssue({
        code: "custom",
        path: ["ptkp_status"],
        message: "Status PTKP tidak dikenal.",
      });
    }
    if (
      input.salary_type === "FLAT_DAILY" &&
      (input.daily_rate < DAILY_RATE_MIN || input.daily_rate > DAILY_RATE_MAX)
    ) {
      ctx.addIssue({
        code: "custom",
        path: ["daily_rate"],
        message: `Tarif harian harus antara Rp ${DAILY_RATE_MIN} dan Rp ${DAILY_RATE_MAX}.`,
      });
    }
  });

const UPSERT_SALARY_CONFIG_SQL = `
  INSERT INTO salary_configs (
    id, id_karyawan, rate_per_hour, ptkp_status, effective_date, created_by, created_at,
    salary_type, daily_rate
  ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
  ON CONFLICT(id_karyawan, effective_date) DO UPDATE SET
    rate_per_hour = excluded.rate_per_hour,
    ptkp_status = excluded.ptkp_status,
    created_by = excluded.created_by,
    salary_type = excluded.salary_type,
    daily_rate = excluded.daily_rate;
`;

/**
 * Penerapan massal rate gaji (`HOURLY` atau `FLAT_DAILY`) berdasarkan cakupan
 * karyawan aktif. Cerminan `desktop_save_salary_configs_bulk` di Rust.
 */
export async function POST(request: NextRequest) {
  try {
    const actor = await requireWebPermission(request, "payroll.config.manage");
    assertSameOriginMutation(request);
    await ensureServerDatabaseInitialized();
    const client = getServerDatabase();

    const parsed = bulkSalarySchema.safeParse(await readJsonBody(request));
    if (!parsed.success) {
      throw new ApiRequestError(
        parsed.error.issues[0]?.message ??
          "Data tambah massal rate tidak valid.",
        400,
      );
    }
    const input = parsed.data;
    const ptkpOverride = input.ptkp_status.toUpperCase();
    const jenisPersonil = input.jenis_personil || null;
    const divisi = input.divisi || null;
    const idCabang = input.id_cabang || null;

    const candidatesRes = await client.execute({
      sql: `
        SELECT md.id_unik,
               COALESCE((
                 SELECT sc.ptkp_status FROM salary_configs sc
                 WHERE sc.id_karyawan = md.id_unik
                 ORDER BY sc.effective_date DESC LIMIT 1
               ), 'TK/0') AS latest_ptkp,
               EXISTS(
                 SELECT 1 FROM salary_configs sc
                 WHERE sc.id_karyawan = md.id_unik
               ) AS has_config,
               (
                 SELECT sc.id FROM salary_configs sc
                 WHERE sc.id_karyawan = md.id_unik AND sc.effective_date = ?1
               ) AS existing_id
        FROM master_data md
        WHERE md.status_aktif = 'Aktif'
          AND (?2 IS NULL OR LOWER(COALESCE(md.jenis_personil, '')) = LOWER(?2))
          AND (?3 IS NULL OR md.divisi = ?3)
          AND (?4 IS NULL OR md.id_cabang = ?4)
        ORDER BY md.id_unik;
      `,
      args: [input.effective_date, jenisPersonil, divisi, idCabang],
    });

    if (candidatesRes.rows.length === 0) {
      throw new ApiRequestError(
        "Tidak ada karyawan aktif pada cakupan yang dipilih.",
        400,
      );
    }

    const totalCandidates = candidatesRes.rows.length;
    const toApply = candidatesRes.rows.filter(
      (row) => input.overwrite_existing || Number(row.has_config ?? 0) === 0,
    );
    const totalSkipped = totalCandidates - toApply.length;

    if (toApply.length > 0) {
      const now = new Date().toISOString();
      const stamp = Date.now();
      const ratePerHour =
        input.salary_type === "FLAT_DAILY" ? 0 : input.rate_per_hour;
      const dailyRate =
        input.salary_type === "FLAT_DAILY" ? input.daily_rate : 0;

      for (let offset = 0; offset < toApply.length; offset += 100) {
        await client.batch(
          toApply.slice(offset, offset + 100).map((row, idx) => ({
            sql: UPSERT_SALARY_CONFIG_SQL,
            args: [
              row.existing_id
                ? String(row.existing_id)
                : `sc-${stamp}-${offset + idx}`,
              String(row.id_unik),
              ratePerHour,
              ptkpOverride || String(row.latest_ptkp || "TK/0"),
              input.effective_date,
              actor.username,
              now,
              input.salary_type,
              dailyRate,
            ],
          })),
          "write",
        );
      }
    }

    return noStoreJson({
      total_applied: toApply.length,
      total_skipped: totalSkipped,
      total_candidates: totalCandidates,
    });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
