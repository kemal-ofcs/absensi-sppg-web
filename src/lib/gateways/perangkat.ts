"use client";

import { requestWebApi } from "@/lib/client/api-client";
import { isDesktopRuntime } from "@/lib/runtime/app-runtime";
import { invokeDesktop } from "@/lib/runtime/desktop-commands";
import type { PerangkatTerdaftar } from "@/lib/validations/perangkat";

/** Daftar perangkat yang pernah memakai database ini (T-18). Superadmin. */
export async function daftarPerangkat(): Promise<PerangkatTerdaftar[]> {
  if (isDesktopRuntime()) {
    return invokeDesktop<PerangkatTerdaftar[]>("desktop_list_devices");
  }
  const response = await requestWebApi<{ data: PerangkatTerdaftar[] }>(
    "/api/settings/devices/query",
    "POST",
    {},
  );
  return response.data;
}

/** Cabut perangkat: pada sync berikutnya ia membuang sesi dan token database. */
export async function cabutPerangkat(
  kodePerangkat: string,
  alasan: string,
): Promise<void> {
  if (isDesktopRuntime()) {
    await invokeDesktop("desktop_revoke_device", { kodePerangkat, alasan });
    return;
  }
  await requestWebApi("/api/settings/devices", "POST", {
    aksi: "cabut",
    kodePerangkat,
    alasan,
  });
}

export async function pulihkanPerangkat(kodePerangkat: string): Promise<void> {
  if (isDesktopRuntime()) {
    await invokeDesktop("desktop_restore_device", { kodePerangkat });
    return;
  }
  await requestWebApi("/api/settings/devices", "POST", {
    aksi: "pulihkan",
    kodePerangkat,
  });
}
