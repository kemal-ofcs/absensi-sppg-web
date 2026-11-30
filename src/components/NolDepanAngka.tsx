"use client";

import { useEffect } from "react";

/** `"0300"` → `"300"`, `"-007"` → `"-7"`, `"00.5"` → `"0.5"`; selain itu apa adanya. */
export function buangNolDepan(nilai: string): string {
  return nilai.replace(/^(-?)0+(?=\d)/, "$1");
}

/**
 * Membuang nol di depan pada setiap `<input type="number">` di dalam shell,
 * dipasang di `AppShell` dan `MobileAppShell`.
 *
 * Input angka terkendali yang berisi `0` lalu diketik `300` tampil `0300`:
 * React tidak menulis ulang DOM bila `Number("0300") === 300`. State-nya sudah
 * benar, hanya tampilannya yang tertinggal.
 *
 * Dirapikan SESUDAH React memproses event (bubble + microtask). Menulis
 * `value` lebih dulu ikut memperbarui pelacak nilai React, sehingga `onChange`
 * tidak terpicu dan state tertinggal di nilai lama.
 */
export function NolDepanAngka() {
  useEffect(() => {
    const padaInput = (event: Event) => {
      const input = event.target;
      if (!(input instanceof HTMLInputElement) || input.type !== "number") {
        return;
      }
      queueMicrotask(() => {
        const rapi = buangNolDepan(input.value);
        if (rapi !== input.value) input.value = rapi;
      });
    };
    document.addEventListener("input", padaInput);
    return () => document.removeEventListener("input", padaInput);
  }, []);

  return null;
}
