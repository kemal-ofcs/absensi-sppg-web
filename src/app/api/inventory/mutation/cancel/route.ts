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
import { cancelMutation } from "@/lib/services/inventory";
import { tolakBatalSendiri } from "@/lib/services/pemisahan-tugas";
import { PENCATAT_MUTASI_INVENTARIS_SQL } from "@/lib/validations/pemisahan-tugas";

export const runtime = "nodejs";

const bodySchema = z
  .object({ idMutasi: z.string().min(1).max(160), alasan: z.string() })
  .strict();

export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    const actor = await requireWebPermission(request, "inventory.adjust");
    await ensureServerDatabaseInitialized();
    const parsed = bodySchema.safeParse(await readJsonBody(request));
    if (!parsed.success) {
      return noStoreJson(
        { sukses: false, pesan: "Permintaan inventaris tidak valid." },
        400,
      );
    }
    // T-39: catatan tidak dibatalkan pencatatnya sendiri.
    await tolakBatalSendiri(
      getServerDatabase(),
      actor,
      PENCATAT_MUTASI_INVENTARIS_SQL,
      parsed.data.idMutasi,
    );
    return noStoreJson(
      await cancelMutation(
        getServerDatabase(),
        actor.username,
        parsed.data.idMutasi,
        parsed.data.alasan,
      ),
    );
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
