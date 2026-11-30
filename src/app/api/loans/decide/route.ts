import type { NextRequest } from "next/server";
import { z } from "zod";
import { requireWebPermission } from "@/lib/server/auth/authorize";
import {
  ensureServerDatabaseInitialized,
  getServerDatabase,
} from "@/lib/server/db";
import {
  noStoreJson,
  readJsonBody,
  toApiErrorResponse,
} from "@/lib/server/http/api-response";
import { assertSameOriginMutation } from "@/lib/server/http/request-security";
import { karyawanAktor } from "@/lib/services/hr-pengajuan";
import { decideLoan } from "@/lib/services/loan";
import { pemutusKasbonDitolak } from "@/lib/validations/loan";

export const runtime = "nodejs";

const bodySchema = z
  .object({
    idPinjaman: z.string().min(1).max(160),
    aksi: z.enum(["setujui", "tolak", "batalkan"]),
    idAkunKas: z.string().max(160).nullish(),
  })
  .strict();

export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    const actor = await requireWebPermission(request, "loan.approve");
    await ensureServerDatabaseInitialized();
    const parsed = bodySchema.safeParse(await readJsonBody(request));
    if (!parsed.success) {
      return noStoreJson(
        { sukses: false, pesan: "Permintaan pembukuan tidak valid." },
        400,
      );
    }
    const pinjaman = await getServerDatabase().execute({
      sql: "SELECT diajukan_oleh, id_karyawan FROM keu_pinjaman WHERE id_pinjaman = ?;",
      args: [parsed.data.idPinjaman],
    });
    const baris = pinjaman.rows[0];
    const ditolak = baris
      ? pemutusKasbonDitolak({
          aksi: parsed.data.aksi,
          pemutus: actor.username,
          pemutusIdKaryawan: await karyawanAktor(getServerDatabase(), actor),
          superadmin: actor.isSuperadmin,
          diajukanOleh: String(baris.diajukan_oleh ?? ""),
          idKaryawanPinjaman: String(baris.id_karyawan ?? ""),
        })
      : null;
    if (ditolak) return noStoreJson({ sukses: false, pesan: ditolak }, 403);
    return noStoreJson(
      await decideLoan(
        getServerDatabase(),
        actor.username,
        parsed.data.idPinjaman,
        parsed.data.aksi,
        parsed.data.idAkunKas ?? null,
      ),
    );
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
