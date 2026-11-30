import "server-only";

import { NextResponse } from "next/server";
import { AuthorizationError } from "@/lib/auth/permission-assertion";
import {
  JsonBodyError,
  readBoundedJsonBody,
} from "@/lib/server/http/json-body";

export class ApiRequestError extends Error {
  constructor(
    message: string,
    readonly status: 400 | 404 | 409 | 413 | 415,
  ) {
    super(message);
    this.name = "ApiRequestError";
  }
}

export function noStoreJson(body: unknown, status = 200) {
  return NextResponse.json(body, {
    status,
    headers: { "Cache-Control": "no-store" },
  });
}

export async function readJsonBody<T>(request: Request, maxBytes = 2_097_152) {
  try {
    return await readBoundedJsonBody<T>(request, maxBytes);
  } catch (error) {
    if (error instanceof JsonBodyError) {
      throw new ApiRequestError(error.message, error.status);
    }
    throw error;
  }
}

export function toApiErrorResponse(error: unknown) {
  if (error instanceof AuthorizationError || error instanceof ApiRequestError) {
    return noStoreJson({ sukses: false, pesan: error.message }, error.status);
  }

  const message = error instanceof Error ? error.message : "Operasi gagal.";
  if (message.toLowerCase().includes("fetch failed")) {
    return noStoreJson(
      {
        sukses: false,
        pesan:
          "Database server sedang tidak dapat dijangkau. Periksa koneksi internet lalu coba sinkronkan kembali.",
      },
      503,
    );
  }
  if (message.includes("UNIQUE")) {
    return noStoreJson(
      {
        sukses: false,
        pesan: "Kode, username, ID, atau nama unik tersebut sudah digunakan.",
      },
      409,
    );
  }
  // Galat mentah dari SQLite/libSQL membocorkan nama tabel dan kolom ke klien
  // ("no such table: hr_profil"). Pesan domain berbahasa Indonesia tetap
  // diteruskan; hanya bentuk galat database yang disamarkan.
  if (
    /SQLITE_|SQLite error|LibsqlError|no such (table|column)|constraint failed/i.test(
      message,
    )
  ) {
    console.error("[api] galat database:", error);
    return noStoreJson(
      {
        sukses: false,
        pesan: "Operasi gagal karena kesalahan database. Hubungi admin.",
      },
      500,
    );
  }
  // T-46: galat pemrograman dan galat sistem Node membawa nama properti,
  // path berkas, atau alamat internal. Pesan domain dilempar sebagai `Error`
  // biasa (atau turunannya) dan tetap diteruskan di bawah.
  if (galatTakTerduga(error)) {
    console.error("[api] galat tak terduga:", error);
    return noStoreJson(
      {
        sukses: false,
        pesan: "Operasi gagal karena kesalahan sistem. Hubungi admin.",
      },
      500,
    );
  }
  const isConflict =
    message.includes("terakhir") ||
    message.includes("masih dipakai") ||
    message.includes("histori") ||
    message.includes("tidak dapat dihapus");
  return noStoreJson({ sukses: false, pesan: message }, isConflict ? 409 : 400);
}

function galatTakTerduga(error: unknown): boolean {
  if (
    error instanceof TypeError ||
    error instanceof RangeError ||
    error instanceof ReferenceError ||
    error instanceof SyntaxError
  ) {
    return true;
  }
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" && /^E[A-Z_]+$/.test(code);
}

export function parsePositiveId(value: unknown, label: string) {
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 1) {
    throw new ApiRequestError(`${label} tidak valid.`, 400);
  }
  return parsed;
}
