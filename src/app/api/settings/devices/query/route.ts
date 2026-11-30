import type { NextRequest } from "next/server";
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
import { daftarPerangkat } from "@/lib/services/perangkat";

export const runtime = "nodejs";

/** Daftar perangkat terdaftar (T-18). Superadmin, padanan `desktop_list_devices`. */
export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    await requireWebPermission(request, "settings.manage", true);
    await ensureServerDatabaseInitialized();
    return noStoreJson({ data: await daftarPerangkat(getServerDatabase()) });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
