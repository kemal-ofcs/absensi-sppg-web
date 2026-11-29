import type { NextRequest } from "next/server";
import { requireWebPermission } from "@/lib/server/auth/authorize";
import { ensureServerDatabaseInitialized } from "@/lib/server/db";
import {
  noStoreJson,
  readJsonBody,
  toApiErrorResponse,
} from "@/lib/server/http/api-response";
import { assertSameOriginMutation } from "@/lib/server/http/request-security";
import { getDaftarKaryawan } from "@/lib/services/employee";

export const runtime = "nodejs";

interface EmployeeQueryBody {
  search?: unknown;
  divisi?: unknown;
  status_aktif?: unknown;
  id_cabang?: unknown;
  jenis_personil?: unknown;
  id_shift?: unknown;
  status_backup?: unknown;
}

export async function POST(request: NextRequest) {
  try {
    assertSameOriginMutation(request);
    await requireWebPermission(request, "employees.view");
    const body = await readJsonBody<EmployeeQueryBody>(request);
    await ensureServerDatabaseInitialized();
    const value = (input: unknown, maximum: number) =>
      typeof input === "string" ? input.trim().slice(0, maximum) : undefined;
    const shiftNum =
      typeof body.id_shift === "number" &&
      Number.isInteger(body.id_shift) &&
      body.id_shift > 0
        ? body.id_shift
        : undefined;
    return noStoreJson({
      sukses: true,
      employees: await getDaftarKaryawan({
        search: value(body.search, 100),
        divisi: value(body.divisi, 100),
        status_aktif: value(body.status_aktif, 16),
        id_cabang: value(body.id_cabang, 160),
        jenis_personil: value(body.jenis_personil, 64),
        id_shift: shiftNum,
        status_backup: value(body.status_backup, 32),
      }),
    });
  } catch (error) {
    return toApiErrorResponse(error);
  }
}
