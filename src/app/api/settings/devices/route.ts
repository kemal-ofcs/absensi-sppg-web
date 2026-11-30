import type { NextRequest } from "next/server";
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
import { cabutPerangkat, pulihkanPerangkat } from "@/lib/services/perangkat";
import { aksiPerangkatSchema } from "@/lib/validations/perangkat";

export const runtime = "nodejs";

/**
 * Cabut atau pulihkan perangkat (T-18). Superadmin, padanan
 * `desktop_revoke_device` / `desktop_restore_device`.
 */
export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    const actor = await requireWebPermission(request, "settings.manage", true);
    await ensureServerDatabaseInitialized();
    const parsed = aksiPerangkatSchema.safeParse(await readJsonBody(request));
    if (!parsed.success) {
      return noStoreJson(
        {
          sukses: false,
          pesan: parsed.error.issues[0]?.message ?? "Permintaan tidak valid.",
        },
        400,
      );
    }
    const client = getServerDatabase();
    if (parsed.data.aksi === "cabut") {
      await cabutPerangkat(
        client,
        actor.username,
        parsed.data.kodePerangkat,
        parsed.data.alasan,
      );
    } else {
      await pulihkanPerangkat(client, parsed.data.kodePerangkat);
    }
    return noStoreJson({ sukses: true });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
