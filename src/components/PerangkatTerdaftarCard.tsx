"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import {
  cabutPerangkat,
  daftarPerangkat,
  pulihkanPerangkat,
} from "@/lib/gateways/perangkat";
import {
  ALASAN_CABUT_MAKS,
  ALASAN_CABUT_MIN,
  type PerangkatTerdaftar,
} from "@/lib/validations/perangkat";

/**
 * Perangkat yang memakai database ini, dengan sakelar cabut (temuan T-18).
 * Satu berkas untuk Web/Desktop dan Mobile (`filesToCopy`).
 *
 * Mencabut hanya membuat perangkat itu membuang token yang tersimpan di
 * dalamnya. Bila tokennya mungkin sudah disalin, kunci database diganti
 * (`deploy/README.md`).
 */
export function PerangkatTerdaftarCard() {
  const [daftar, setDaftar] = useState<PerangkatTerdaftar[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [kodeDicabut, setKodeDicabut] = useState<string | null>(null);
  const [alasan, setAlasan] = useState("");
  const [busy, setBusy] = useState(false);
  const isSubmittingRef = useRef(false);

  const muat = useCallback(async () => {
    try {
      setDaftar(await daftarPerangkat());
    } catch (caught) {
      setError(
        caught instanceof Error
          ? caught.message
          : "Daftar perangkat tidak dapat dimuat.",
      );
    }
  }, []);

  useEffect(() => {
    void muat();
  }, [muat]);

  const jalankan = async (aksi: () => Promise<void>) => {
    if (isSubmittingRef.current) return;
    isSubmittingRef.current = true;
    setBusy(true);
    setError(null);
    try {
      await aksi();
      setKodeDicabut(null);
      setAlasan("");
      await muat();
    } catch (caught) {
      setError(
        caught instanceof Error ? caught.message : "Perubahan tidak tersimpan.",
      );
    } finally {
      isSubmittingRef.current = false;
      setBusy(false);
    }
  };

  return (
    <section className="app-panel rounded-3xl p-5 sm:p-7">
      <h2 className="text-base font-black text-white">Perangkat terdaftar</h2>
      <p className="mt-1 max-w-2xl text-sm leading-6 text-slate-400">
        Desktop dan HP yang memakai database ini. Perangkat yang dicabut keluar
        dan menghapus token databasenya begitu ia tersambung lagi, paling lama 5
        menit kemudian. Bila tokennya mungkin sudah disalin, ganti juga kunci
        databasenya.
      </p>

      {error ? (
        <p
          role="alert"
          className="mt-4 rounded-xl border border-rose-500/30 bg-rose-500/10 p-3 text-xs font-bold text-rose-200"
        >
          {error}
        </p>
      ) : null}

      {daftar === null ? (
        <p className="mt-4 text-xs text-slate-400">Memuat daftar perangkat…</p>
      ) : daftar.length === 0 ? (
        <p className="mt-4 text-xs text-slate-400">
          Belum ada perangkat yang tercatat. Perangkat tercatat saat ia
          menyinkronkan data.
        </p>
      ) : (
        <ul className="mt-4 space-y-3">
          {daftar.map((perangkat) => (
            <li
              key={perangkat.kode_perangkat}
              className="rounded-2xl border border-white/10 bg-slate-950/60 p-3"
            >
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <p className="break-words text-sm font-bold text-white">
                    {perangkat.nama || "Tanpa nama"}
                    {perangkat.perangkat_ini ? (
                      <span className="ml-1 text-[11px] font-bold text-cyan-300">
                        (perangkat ini)
                      </span>
                    ) : null}
                  </p>
                  <p className="mt-0.5 break-all font-mono text-[11px] text-slate-400">
                    {perangkat.kode_perangkat} · {perangkat.platform}
                  </p>
                  <p className="mt-0.5 text-[11px] text-slate-400">
                    Terakhir aktif {perangkat.terakhir_terlihat} WIB
                    {perangkat.operator_terakhir
                      ? `, ${perangkat.operator_terakhir}`
                      : ""}
                  </p>
                  {perangkat.dicabut_pada ? (
                    <p className="mt-1 text-[11px] font-bold text-rose-300">
                      Dicabut {perangkat.dicabut_pada} WIB oleh{" "}
                      {perangkat.dicabut_oleh}: {perangkat.alasan_cabut}
                    </p>
                  ) : null}
                </div>

                {perangkat.dicabut_pada ? (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() =>
                      void jalankan(() =>
                        pulihkanPerangkat(perangkat.kode_perangkat),
                      )
                    }
                    className="min-h-10 rounded-xl border border-white/10 px-3 text-xs font-bold text-slate-200 disabled:opacity-50"
                  >
                    Batalkan pencabutan
                  </button>
                ) : perangkat.perangkat_ini ||
                  kodeDicabut === perangkat.kode_perangkat ? null : (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => {
                      setKodeDicabut(perangkat.kode_perangkat);
                      setAlasan("");
                    }}
                    className="min-h-10 rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 text-xs font-bold text-rose-300 disabled:opacity-50"
                  >
                    Cabut
                  </button>
                )}
              </div>

              {kodeDicabut === perangkat.kode_perangkat ? (
                <div className="mt-3 space-y-2">
                  <label className="block space-y-1.5 text-xs font-bold text-slate-300">
                    Alasan pencabutan
                    <input
                      value={alasan}
                      onChange={(event) => setAlasan(event.target.value)}
                      maxLength={ALASAN_CABUT_MAKS}
                      placeholder="Misalnya: laptop hilang"
                      className="min-h-11 w-full rounded-xl border border-white/10 bg-slate-950 px-3 text-xs text-white outline-none focus:border-cyan-400"
                    />
                  </label>
                  <p className="text-[11px] leading-4 text-slate-400">
                    Untuk memakai perangkat ini lagi, batalkan pencabutannya
                    lalu isi ulang token database di perangkat itu.
                  </p>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      disabled={busy || alasan.trim().length < ALASAN_CABUT_MIN}
                      onClick={() =>
                        void jalankan(() =>
                          cabutPerangkat(perangkat.kode_perangkat, alasan),
                        )
                      }
                      className="min-h-10 rounded-xl bg-rose-500 px-4 text-xs font-black text-on-accent disabled:opacity-50"
                    >
                      {busy ? "Mencabut…" : "Cabut perangkat"}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setKodeDicabut(null)}
                      className="min-h-10 rounded-xl border border-white/10 px-4 text-xs font-bold text-slate-300"
                    >
                      Batal
                    </button>
                  </div>
                </div>
              ) : null}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
