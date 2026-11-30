import type { NextRequest } from "next/server";
import { formatTanggalOperasional } from "@/lib/attendance/time-policy";
import { requireWebPermission } from "@/lib/server/auth/authorize";
import {
  ensureServerDatabaseInitialized,
  getServerDatabase,
} from "@/lib/server/db";
import {
  noStoreJson,
  toApiErrorResponse,
} from "@/lib/server/http/api-response";
import { assertSameOriginMutation } from "@/lib/server/http/request-security";
import { recordOperationalChange } from "@/lib/server/operational/change-log";
import { jalankanAuditKualitasAbsensi } from "@/lib/services/alfa-audit";

export const runtime = "nodejs";

export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    // Audit ini ikut menulis baris alfa, jadi izinnya sama dengan
    // `desktop_trigger_generate_alfa` (temuan T-30), bukan izin lihat.
    const actor = await requireWebPermission(request, "alfa.trigger");
    await ensureServerDatabaseInitialized();
    const result = await jalankanAuditKualitasAbsensi();
    const revision = await recordOperationalChange(getServerDatabase(), {
      domain: "system",
      entityKey: `alfa:${formatTanggalOperasional(new Date())}`,
      operation: "audit-alfa",
      payload: result.ringkasan,
      actorOperatorId: actor.id,
    });
    return noStoreJson({ ...result, revision });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
