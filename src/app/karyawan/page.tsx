"use client";

import Image from "next/image";
import Link from "next/link";
import { redirect } from "next/navigation";
import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppShell } from "@/components/AppShell";
import {
  jalankanBerurutan,
  ringkasHasil,
} from "@/components/operational/aturanPilihPersonil";
import {
  PersonnelPhotoField,
  type StagedPhotoData,
} from "@/components/PersonnelPhotoField";
import {
  alihkanSatu,
  alihkanSemuaTampil,
  type KolomMassal,
  terapkanKolomMassal,
} from "@/components/personnel/aturanUbahMassal";
import { IsianOrganisasi } from "@/components/personnel/IsianOrganisasi";
import {
  type TerapkanMassal,
  UbahMassal,
} from "@/components/personnel/UbahMassal";
import { FeedbackBanner } from "@/components/ui/FeedbackBanner";
import { Icon } from "@/components/ui/Icon";
import { konfirmasiData } from "@/components/ui/KonfirmasiData";
import { Modal } from "@/components/ui/Modal";
import { PageHeader } from "@/components/ui/PageHeader";
import { PilihCari } from "@/components/ui/PilihCari";
import { canAccessArea, hasPermission } from "@/lib/auth/access";
import { saveFileWithPicker } from "@/lib/client/download";
import {
  downloadEmployeeTemplate,
  exportEmployees,
  readEmployeeWorkbook,
} from "@/lib/client/employee-workbook";
import { createQrPng, employeeQrPayload } from "@/lib/client/qr-code";
import { useAuth } from "@/lib/context/AuthContext";
import {
  gantiTokenKartu,
  generateTokenMassal,
  getDaftarKaryawan,
  importKaryawanMassal,
  type KaryawanInput,
  tambahKaryawan,
  toggleStatusKaryawan,
  updateKaryawan,
} from "@/lib/gateways/employee";
import { ambilOrganisasi, type Organisasi } from "@/lib/gateways/hris";
import { getDaftarIdCard } from "@/lib/gateways/id-card";
import {
  getPersonnelPhoto,
  type PersonnelPhotoResult,
  simpanFotoPersonil,
} from "@/lib/gateways/personnel-photo";
import { getDaftarShift } from "@/lib/gateways/shift";
import { useHydrated } from "@/lib/hooks/useHydrated";
import {
  createEmployeeIdentifiers,
  draftKaryawanDariBaris,
  firstValidationMessage,
  validateEmployeeDraft,
} from "@/lib/validations/stabilization";

function formatDisplayDate(dateStr: unknown): string {
  if (!dateStr || typeof dateStr !== "string") return "-";
  if (/^\d{2}\/\d{2}\/\d{4}/.test(dateStr)) return dateStr;
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(dateStr);
  if (m) return `${m[3]}/${m[2]}/${m[1]}`;
  return dateStr;
}

export default function KaryawanPage() {
  const isHydrated = useHydrated();
  const { user, isAuthenticated, isLoading: authLoading } = useAuth();
  const canManage = hasPermission(user, "employees.manage");

  const [karyawanList, setKaryawanList] = useState<Record<string, unknown>[]>(
    [],
  );
  const [shiftList, setShiftList] = useState<Record<string, unknown>[]>([]);
  const [loading, setLoading] = useState<boolean>(true);
  const [search, setSearch] = useState<string>("");
  const [appliedSearch, setAppliedSearch] = useState<string>("");
  const [filterStatus, setFilterStatus] = useState<string>("");
  const [filterBackup, setFilterBackup] = useState<string>("");
  const [filterDivisi, setFilterDivisi] = useState<string>("");
  const [filterCabang, setFilterCabang] = useState<string>("");
  const [filterJenis, setFilterJenis] = useState<string>("");
  const [filterShift, setFilterShift] = useState<string>("");
  const [sortBy, setSortBy] = useState<
    "terbaru" | "nama_asc" | "nama_desc" | "masuk_terbaru"
  >("terbaru");
  const [terpilih, setTerpilih] = useState<string[]>([]);
  const importInputRef = useRef<HTMLInputElement>(null);
  const isSubmittingRef = useRef<boolean>(false);

  const [qrPreview, setQrPreview] = useState<{
    id: string;
    nama: string;
    png: string;
  } | null>(null);
  const [konfirmasiGantiToken, setKonfirmasiGantiToken] = useState(false);
  const [detailKaryawan, setDetailKaryawan] = useState<Record<
    string,
    unknown
  > | null>(null);
  const [detailPhoto, setDetailPhoto] = useState<string | null>(null);
  const [loadingPhoto, setLoadingPhoto] = useState<boolean>(false);
  const [stagedPhoto, setStagedPhoto] = useState<StagedPhotoData | null>(null);
  const [bulkWorking, setBulkWorking] = useState(false);

  // Modal State
  const [showModal, setShowModal] = useState<boolean>(false);
  const [isEditing, setIsEditing] = useState<boolean>(false);
  const [editId, setEditId] = useState<string | null>(null);
  const [org, setOrg] = useState<Organisasi | null>(null);
  useEffect(() => {
    ambilOrganisasi()
      .then(setOrg)
      .catch(() => setOrg(null));
  }, []);
  const [formData, setFormData] = useState<KaryawanInput>({
    id_unik: "",
    kode_karyawan: "",
    nama: "",
    divisi: "",
    jabatan_status: "",
    no_hp: "",
    lp: "L",
    id_shift: 1,
    status_aktif: "Aktif",
    tanggal_daftar: new Date().toLocaleDateString("en-CA"),
    catatan: "",
    jenis_personil: "Pegawai",
    tanggal_mulai_aktif: new Date().toLocaleDateString("en-CA"),
    tanggal_selesai_aktif: "",
  });
  const editPunyaKontrak = Boolean(
    isEditing &&
      karyawanList.find((row) => row.id_unik === editId)?.punya_kontrak,
  );
  const [alertMsg, setAlertMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [formErrors, setFormErrors] = useState<Record<string, string>>({});

  const loadData = useCallback(
    async (silent = false) => {
      if (!silent) setLoading(true);
      try {
        const [data, shifts] = await Promise.all([
          getDaftarKaryawan({
            search: appliedSearch,
            divisi: filterDivisi || undefined,
            status_aktif: filterStatus || undefined,
          }),
          getDaftarShift(),
        ]);
        setKaryawanList(data);
        setShiftList(shifts);
        setErrorMsg(null);
      } catch (err: unknown) {
        if (!silent) {
          setErrorMsg(
            err instanceof Error
              ? err.message
              : "Data karyawan belum dapat dimuat.",
          );
        }
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [appliedSearch, filterDivisi, filterStatus],
  );

  useEffect(() => {
    if (isHydrated && isAuthenticated) {
      void loadData();
    }
  }, [isHydrated, isAuthenticated, loadData]);

  useEffect(() => {
    const onSyncCompleted = () => {
      void loadData(true);
    };
    window.addEventListener("sppg:sync-completed", onSyncCompleted);
    return () => {
      window.removeEventListener("sppg:sync-completed", onSyncCompleted);
    };
  }, [loadData]);

  useEffect(() => {
    if (
      !detailKaryawan?.id_unik ||
      typeof detailKaryawan.id_unik !== "string"
    ) {
      setDetailPhoto(null);
      return;
    }
    let cancelled = false;
    setLoadingPhoto(true);
    getPersonnelPhoto(detailKaryawan.id_unik)
      .then((record: PersonnelPhotoResult | null) => {
        if (!cancelled) {
          if (record?.foto_base64) {
            const dataUrl = record.foto_base64.startsWith("data:")
              ? record.foto_base64
              : `data:${record.foto_mime || "image/jpeg"};base64,${record.foto_base64}`;
            setDetailPhoto(dataUrl);
          } else {
            setDetailPhoto(null);
          }
        }
      })
      .catch((err) => {
        console.error("Gagal memuat foto detail karyawan:", err);
        if (!cancelled) {
          setDetailPhoto(null);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoadingPhoto(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [detailKaryawan]);

  const jenisOptions = useMemo(
    () =>
      [
        ...new Set(
          karyawanList
            .map((row) => String(row.jenis_personil ?? "").trim())
            .filter(Boolean),
        ),
      ].sort(),
    [karyawanList],
  );

  const hasActiveFilters = Boolean(
    appliedSearch ||
      filterDivisi ||
      filterCabang ||
      filterJenis ||
      filterShift ||
      filterStatus ||
      filterBackup ||
      sortBy !== "terbaru",
  );

  const karyawanTampil = useMemo(() => {
    const filtered = karyawanList.filter((row) => {
      if (
        filterBackup &&
        String(row.status_backup ?? "NORMAL") !== filterBackup
      )
        return false;
      if (filterCabang && String(row.id_cabang ?? "") !== filterCabang)
        return false;
      if (
        filterJenis &&
        String(row.jenis_personil ?? "")
          .trim()
          .toLowerCase() !== filterJenis.toLowerCase()
      ) {
        return false;
      }
      if (filterShift && String(row.id_shift ?? "") !== filterShift)
        return false;
      return true;
    });

    if (sortBy === "terbaru") return filtered;
    const sorted = [...filtered];
    if (sortBy === "nama_asc") {
      sorted.sort((a, b) =>
        String(a.nama ?? "").localeCompare(String(b.nama ?? ""), "id"),
      );
    } else if (sortBy === "nama_desc") {
      sorted.sort((a, b) =>
        String(b.nama ?? "").localeCompare(String(a.nama ?? ""), "id"),
      );
    } else if (sortBy === "masuk_terbaru") {
      sorted.sort((a, b) => {
        const cmp = String(b.tanggal_daftar ?? "").localeCompare(
          String(a.tanggal_daftar ?? ""),
        );
        if (cmp !== 0) return cmp;
        return String(a.nama ?? "").localeCompare(String(b.nama ?? ""), "id");
      });
    }
    return sorted;
  }, [
    karyawanList,
    filterBackup,
    filterCabang,
    filterJenis,
    filterShift,
    sortBy,
  ]);

  const idKaryawanTampil = useMemo(
    () => karyawanTampil.map((row) => String(row.id_unik)),
    [karyawanTampil],
  );

  const kolomMassal = useMemo<KolomMassal[]>(
    () => [
      {
        key: "id_divisi",
        label: "Divisi",
        opsi: (org?.divisi ?? [])
          .filter((d) => d.is_aktif === 1)
          .map((d) => ({ value: d.id_divisi, label: d.nama })),
      },
      {
        key: "id_jabatan",
        label: "Jabatan",
        opsi: (org?.jabatan ?? [])
          .filter((j) => j.is_aktif === 1)
          .map((j) => ({ value: j.id_jabatan, label: j.nama })),
      },
      {
        key: "id_cabang",
        label: "Cabang",
        opsi: (org?.cabang ?? [])
          .filter((c) => c.is_aktif === 1)
          .map((c) => ({ value: c.id_cabang, label: c.nama })),
      },
      {
        key: "id_shift",
        label: "Shift",
        jenis: "angka",
        opsi: shiftList.map((shift) => ({
          value: String(shift.id_shift),
          label: `${String(shift.nama_shift)} (${String(shift.jam_masuk)} - ${String(shift.jam_pulang)})`,
        })),
      },
      {
        key: "status_aktif",
        label: "Status aktif",
        opsi: [
          { value: "Aktif", label: "Aktif" },
          { value: "Nonaktif", label: "Nonaktif" },
        ],
      },
      { key: "tanggal_mulai_aktif", label: "Mulai aktif", jenis: "tanggal" },
      {
        key: "tanggal_selesai_aktif",
        label: "Selesai aktif",
        jenis: "tanggal",
      },
    ],
    [shiftList, org],
  );

  const divisions = useMemo(
    () =>
      Array.from(
        new Set(
          karyawanList
            .map((k) => String(k.divisi || "").trim())
            .filter((d) => d && d !== "-"),
        ),
      ).sort(),
    [karyawanList],
  );

  const openAddModal = () => {
    setIsEditing(false);
    setEditId(null);
    const identifiers = createEmployeeIdentifiers(crypto.randomUUID());
    const todayStr = new Date().toLocaleDateString("en-CA");
    setFormData({
      id_unik: identifiers.idUnik,
      kode_karyawan: identifiers.kodeKaryawan,
      nama: "",
      divisi: "",
      jabatan_status: "",
      no_hp: "",
      lp: "L",
      id_shift: Number(shiftList[0]?.id_shift || 1),
      status_aktif: "Aktif",
      tanggal_daftar: todayStr,
      catatan: "",
      jenis_personil: "Pegawai",
      tanggal_mulai_aktif: todayStr,
      tanggal_selesai_aktif: "",
    });
    setFormErrors({});
    setErrorMsg(null);
    setStagedPhoto(null);
    setShowModal(true);
  };

  const openEditModal = (row: Record<string, unknown>) => {
    setIsEditing(true);
    const id = String(row.id_unik);
    setEditId(id);
    setFormData(draftKaryawanDariBaris(row));
    setFormErrors({});
    setErrorMsg(null);
    setStagedPhoto(null);
    setShowModal(true);
  };

  const namaKaryawan = (id: string) =>
    String(karyawanList.find((row) => String(row.id_unik) === id)?.nama || id);

  const handleUbahMassal: TerapkanMassal = async (kolom, nilai, onProgres) => {
    if (!canManage || isSubmittingRef.current) return;
    isSubmittingRef.current = true;
    setBulkWorking(true);
    setAlertMsg(null);
    setErrorMsg(null);
    try {
      const hasil = await jalankanBerurutan(
        terpilih,
        async (id) => {
          const row = karyawanList.find((item) => String(item.id_unik) === id);
          if (!row) return { sukses: false, pesan: "tidak ada di daftar" };
          if (kolom.key === "status_aktif") {
            // Jalur yang sama dengan tombol Aktif/Nonaktif per baris.
            await toggleStatusKaryawan(id, nilai as "Aktif" | "Nonaktif");
            return { sukses: true, pesan: "" };
          }
          const draft = terapkanKolomMassal(
            draftKaryawanDariBaris(row),
            kolom,
            nilai,
          );
          const galat = validateEmployeeDraft(draft);
          if (Object.keys(galat).length > 0) {
            return { sukses: false, pesan: firstValidationMessage(galat) };
          }
          await updateKaryawan(id, draft);
          return { sukses: true, pesan: "" };
        },
        onProgres,
      );
      const ringkasan = `Ubah ${kolom.label}: ${ringkasHasil(hasil, namaKaryawan)}`;
      if (hasil.gagal.length > 0) setErrorMsg(ringkasan);
      else setAlertMsg(ringkasan);
      // Yang gagal tetap terpilih supaya bisa langsung dicoba lagi.
      setTerpilih(hasil.gagal.map((item) => item.id));
      await loadData();
    } catch (err: unknown) {
      setErrorMsg(err instanceof Error ? err.message : "Ubah massal gagal.");
    } finally {
      isSubmittingRef.current = false;
      setBulkWorking(false);
    }
  };

  const handleFormSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isSubmittingRef.current) return;
    const validationErrors = validateEmployeeDraft(formData);
    if (Object.keys(validationErrors).length > 0) {
      setFormErrors(validationErrors);
      setErrorMsg(firstValidationMessage(validationErrors));
      return;
    }

    const lanjut = await konfirmasiData([
      { label: "ID", nilai: formData.id_unik },
      { label: "Kode", nilai: formData.kode_karyawan },
      { label: "Nama", nilai: formData.nama },
      { label: "Divisi", nilai: formData.divisi },
      {
        label: "Shift",
        nilai: String(
          shiftList.find(
            (s) => Number(s.id_shift) === Number(formData.id_shift),
          )?.nama_shift ?? "",
        ),
      },
    ]);
    if (!lanjut) return;
    isSubmittingRef.current = true;
    try {
      if (isEditing && editId) {
        await updateKaryawan(editId, formData);
        setAlertMsg(`Data karyawan ${formData.nama} berhasil diperbarui.`);
      } else {
        const res = await tambahKaryawan(formData);
        const newId =
          (res &&
          typeof res === "object" &&
          "id_unik" in res &&
          typeof res.id_unik === "string"
            ? res.id_unik
            : "") || formData.id_unik;
        if (stagedPhoto && newId) {
          try {
            await simpanFotoPersonil(
              newId,
              stagedPhoto.base64,
              stagedPhoto.mime,
            );
          } catch (photoErr) {
            console.error(
              "Karyawan tersimpan tetapi foto gagal disimpan:",
              photoErr,
            );
          }
        }
        setAlertMsg(`Karyawan baru ${formData.nama} berhasil ditambahkan.`);
      }
      setStagedPhoto(null);
      setShowModal(false);
      await loadData();
      setFormErrors({});
    } catch (err: unknown) {
      const msg = err instanceof Error ? err.message : "Gagal menyimpan data.";
      setErrorMsg(msg);
    } finally {
      isSubmittingRef.current = false;
    }
  };

  const handleToggleStatus = async (id_unik: string, currentStatus: string) => {
    if (isSubmittingRef.current) return;
    isSubmittingRef.current = true;
    const nextStatus = currentStatus === "Aktif" ? "Nonaktif" : "Aktif";
    try {
      await toggleStatusKaryawan(id_unik, nextStatus);
      await loadData();
      if (detailKaryawan && detailKaryawan.id_unik === id_unik) {
        setDetailKaryawan({ ...detailKaryawan, status_aktif: nextStatus });
      }
      setAlertMsg(`Status karyawan berhasil diubah menjadi ${nextStatus}.`);
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Gagal mengubah status karyawan.",
      );
    } finally {
      isSubmittingRef.current = false;
    }
  };

  const handleGenerateMassal = async () => {
    if (isSubmittingRef.current) return;
    isSubmittingRef.current = true;
    try {
      const res = await generateTokenMassal();
      setAlertMsg(
        `Berhasil me-generate ${res.total_generated} token QR karyawan.`,
      );
      await loadData();
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Gagal membuat token QR massal.",
      );
    } finally {
      isSubmittingRef.current = false;
    }
  };

  const handleImport = async (file: File) => {
    setBulkWorking(true);
    try {
      const drafts = await readEmployeeWorkbook(file);
      const result = await importKaryawanMassal(drafts);
      setAlertMsg(
        `Import selesai: ${result.berhasil} berhasil, ${result.dilewati} dilewati karena sudah ada/gagal.`,
      );
      await loadData();
    } catch (cause) {
      setErrorMsg(
        cause instanceof Error ? cause.message : "Import Excel gagal.",
      );
    } finally {
      setBulkWorking(false);
      if (importInputRef.current) importInputRef.current.value = "";
    }
  };

  const handleDownloadTemplate = async () => {
    try {
      const res = await downloadEmployeeTemplate();
      if (res.cancelled) return;
      if (res.path) {
        setAlertMsg(`Template Excel berhasil disimpan di: ${res.path}`);
      } else {
        setAlertMsg("Template Excel berhasil diunduh.");
      }
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Gagal mengunduh template Excel.",
      );
    }
  };

  const handleExportEmployees = async () => {
    try {
      const res = await exportEmployees(karyawanTampil);
      if (res.cancelled) return;
      if (res.path) {
        setAlertMsg(`Data karyawan berhasil diekspor ke: ${res.path}`);
      } else {
        setAlertMsg("Data karyawan berhasil diekspor.");
      }
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Gagal mengekspor data Excel.",
      );
    }
  };

  const handleSaveQrPng = async () => {
    if (!qrPreview) return;
    try {
      const safeNama = qrPreview.nama.replace(/[/\\?%*:|"<>]/g, "-").trim();
      const res = await saveFileWithPicker(
        qrPreview.png,
        `qr-${safeNama || qrPreview.id}.png`,
        {
          description: "Gambar QR Absensi (PNG)",
          accept: { "image/png": [".png"] },
        },
      );
      if (res.cancelled) return;
      if (res.path) {
        setAlertMsg(`QR ${qrPreview.nama} berhasil disimpan di: ${res.path}`);
      } else {
        setAlertMsg(`QR ${qrPreview.nama} berhasil disimpan.`);
      }
      setQrPreview(null);
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Gagal menyimpan QR PNG.",
      );
    }
  };

  // Kartu hilang atau terfoto orang lain (T-08/T-16): token baru membuat
  // kartu lama langsung tidak bisa di-scan.
  const handleGantiToken = async () => {
    if (!qrPreview || isSubmittingRef.current) return;
    isSubmittingRef.current = true;
    try {
      const hasil = await gantiTokenKartu(qrPreview.id);
      setQrPreview({ ...qrPreview, png: await createQrPng(hasil.qr_code) });
      setKonfirmasiGantiToken(false);
      setAlertMsg(
        `Token kartu ${qrPreview.nama} sudah diganti. Kartu lama tidak berlaku lagi, cetak ulang kartunya.`,
      );
      await loadData();
    } catch (err: unknown) {
      setErrorMsg(
        err instanceof Error ? err.message : "Token kartu gagal diganti.",
      );
    } finally {
      isSubmittingRef.current = false;
    }
  };

  const handleShowQr = async (row: Record<string, unknown>) => {
    try {
      let payload = employeeQrPayload(row);
      if (!payload) {
        const cards = await getDaftarIdCard({ search: String(row.id_unik) });
        const card = cards.find(
          (item) => String(item.id_unik) === String(row.id_unik),
        );
        payload = employeeQrPayload(card ?? {});
      }
      if (!payload) {
        throw new Error(
          "Token QR karyawan belum tersedia. Jalankan Generate QR Token Massal lalu coba lagi.",
        );
      }
      setQrPreview({
        id: String(row.id_unik),
        nama: String(row.nama),
        png: await createQrPng(payload),
      });
    } catch (cause) {
      setErrorMsg(cause instanceof Error ? cause.message : "QR gagal dibuat.");
    }
  };

  if (!isHydrated || authLoading) {
    return (
      <div className="min-h-screen bg-slate-950 flex flex-col items-center justify-center p-6 text-slate-100 font-sans">
        <div className="flex flex-col items-center gap-3">
          <div className="w-10 h-10 border-4 border-sky-500 border-t-transparent rounded-full animate-spin"></div>
          <p className="text-xs text-slate-400 font-mono animate-pulse">
            Memuat Data Karyawan...
          </p>
        </div>
      </div>
    );
  }

  if (!isAuthenticated) redirect("/login");
  if (!canAccessArea(user, "karyawan")) redirect("/forbidden");

  return (
    <AppShell contentClassName="w-full space-y-6 px-4 py-6 sm:px-6 md:py-8 lg:px-8">
      <PageHeader
        eyebrow="Master Data Management"
        title="Manajemen Master Data Karyawan"
        description="Kelola profil lengkap 14 parameter karyawan, shift kerja, status keaktifan, dan QR token absensi."
        actions={
          canManage ? (
            <div className="flex flex-wrap items-center gap-2 sm:gap-2.5">
              <input
                ref={importInputRef}
                type="file"
                accept=".xlsx"
                className="hidden"
                onChange={(event) => {
                  const file = event.target.files?.[0];
                  if (file) void handleImport(file);
                }}
              />
              <button
                type="button"
                disabled={bulkWorking}
                onClick={() => importInputRef.current?.click()}
                className="flex items-center gap-1.5 rounded-xl border border-emerald-500/40 bg-slate-800 px-3.5 py-2 text-xs font-semibold text-emerald-300 shadow-sm transition hover:bg-slate-700 disabled:opacity-50"
              >
                <Icon name="upload" className="size-3.5" />
                <span>{bulkWorking ? "Memproses…" : "Import Excel"}</span>
              </button>
              <button
                type="button"
                onClick={handleDownloadTemplate}
                className="flex items-center gap-1.5 rounded-xl border border-slate-700 bg-slate-800 px-3.5 py-2 text-xs font-semibold text-slate-300 transition hover:bg-slate-700"
              >
                <Icon name="document" className="size-3.5" />
                <span>Template</span>
              </button>
              <button
                type="button"
                onClick={handleExportEmployees}
                className="flex items-center gap-1.5 rounded-xl border border-sky-500/40 bg-slate-800 px-3.5 py-2 text-xs font-semibold text-sky-300 shadow-sm transition hover:bg-slate-700"
              >
                <Icon name="download" className="size-3.5" />
                <span>Export Excel</span>
              </button>

              <button
                type="button"
                onClick={handleGenerateMassal}
                className="flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-slate-800 px-3.5 py-2 text-xs font-semibold text-amber-300 shadow-sm transition hover:bg-slate-700"
              >
                <Icon name="scanner" className="size-3.5" />
                <span>Generate QR Massal</span>
              </button>

              <button
                type="button"
                onClick={openAddModal}
                className="flex items-center gap-1.5 rounded-xl bg-gradient-to-r from-sky-600 to-blue-600 px-4 py-2 text-xs font-bold text-on-accent shadow-lg shadow-sky-950/60 transition hover:from-sky-500 hover:to-blue-500 active:scale-95"
              >
                <span>+ Tambah Karyawan</span>
              </button>
            </div>
          ) : null
        }
      />

      {/* Alert Feedback */}
      {alertMsg ? (
        <FeedbackBanner tone="success" onDismiss={() => setAlertMsg(null)}>
          {alertMsg}
        </FeedbackBanner>
      ) : null}
      {errorMsg && !showModal ? (
        <FeedbackBanner tone="error" onDismiss={() => setErrorMsg(null)}>
          {errorMsg}
        </FeedbackBanner>
      ) : null}

      {/* Search & Filter Bar */}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          setAppliedSearch(search.trim());
        }}
        className="app-group-bar flex flex-col items-center justify-between gap-3 rounded-2xl border border-slate-800 bg-slate-900/80 p-4 sm:flex-row font-mono text-xs"
      >
        <div className="flex w-full gap-2 sm:max-w-md">
          <input
            type="text"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Cari ID, Kode, Nama, Divisi, Jabatan..."
            className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3.5 text-xs text-white outline-none transition focus:border-sky-500 placeholder:text-slate-600"
          />
          <button
            type="submit"
            className="min-h-10 rounded-xl bg-sky-700 px-4 text-xs font-bold text-on-accent hover:bg-sky-600"
          >
            Cari
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2 w-full sm:w-auto">
          <PilihCari
            id="karyawan-filter-divisi"
            value={filterDivisi}
            onChange={(e) => setFilterDivisi(e.target.value)}
            className="min-h-10 w-44 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
          >
            <option value="">Semua Divisi</option>
            {divisions.map((div) => (
              <option key={div} value={div}>
                {div}
              </option>
            ))}
          </PilihCari>

          {(org?.cabang ?? []).length > 0 ? (
            <PilihCari
              id="karyawan-filter-cabang"
              value={filterCabang}
              onChange={(e) => setFilterCabang(e.target.value)}
              className="min-h-10 w-44 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
            >
              <option value="">Semua Cabang</option>
              {(org?.cabang ?? []).map((c) => (
                <option key={c.id_cabang} value={c.id_cabang}>
                  {c.nama}
                </option>
              ))}
            </PilihCari>
          ) : null}

          <select
            id="karyawan-filter-jenis"
            value={filterJenis}
            onChange={(e) => setFilterJenis(e.target.value)}
            className="min-h-10 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
            aria-label="Saring berdasarkan jenis personil"
          >
            <option value="">Semua Jenis</option>
            {jenisOptions.map((jenis) => (
              <option key={jenis} value={jenis}>
                {jenis}
              </option>
            ))}
          </select>

          <select
            id="karyawan-filter-shift"
            value={filterShift}
            onChange={(e) => setFilterShift(e.target.value)}
            className="min-h-10 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
            aria-label="Saring berdasarkan shift kerja"
          >
            <option value="">Semua Shift</option>
            {shiftList.map((s) => (
              <option key={String(s.id_shift)} value={String(s.id_shift)}>
                {String(s.nama_shift)}
              </option>
            ))}
          </select>

          <select
            id="karyawan-filter-status"
            value={filterStatus}
            onChange={(e) => setFilterStatus(e.target.value)}
            className="min-h-10 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
          >
            <option value="">Semua Status</option>
            <option value="Aktif">Status: Aktif</option>
            <option value="Nonaktif">Status: Nonaktif</option>
          </select>

          <select
            id="karyawan-filter-backup"
            value={filterBackup}
            onChange={(e) => setFilterBackup(e.target.value)}
            className="min-h-10 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
            aria-label="Saring berdasarkan tipe penugasan"
          >
            <option value="">Semua Tipe</option>
            <option value="NORMAL">Karyawan Utama</option>
            <option value="BACKUP">Sedang Jadi Backup</option>
          </select>

          <select
            id="karyawan-sort-select"
            value={sortBy}
            onChange={(e) =>
              setSortBy(
                e.target.value as
                  | "terbaru"
                  | "nama_asc"
                  | "nama_desc"
                  | "masuk_terbaru",
              )
            }
            className="min-h-10 rounded-xl border border-slate-800 bg-slate-950 px-3 text-xs text-slate-300 outline-none focus:border-sky-500"
            aria-label="Urutkan daftar karyawan"
          >
            <option value="terbaru">Urut: Terbaru Ditambahkan</option>
            <option value="masuk_terbaru">Urut: Tanggal Masuk Terbaru</option>
            <option value="nama_asc">Urut: Nama A–Z</option>
            <option value="nama_desc">Urut: Nama Z–A</option>
          </select>

          {hasActiveFilters ? (
            <button
              type="button"
              onClick={() => {
                setSearch("");
                setAppliedSearch("");
                setFilterDivisi("");
                setFilterCabang("");
                setFilterJenis("");
                setFilterShift("");
                setFilterStatus("");
                setFilterBackup("");
                setSortBy("terbaru");
              }}
              className="min-h-10 rounded-xl border border-slate-700 bg-slate-800 px-3 text-xs font-semibold text-slate-200 hover:bg-slate-700"
            >
              Reset Filter
            </button>
          ) : null}
        </div>
      </form>

      {canManage ? (
        <UbahMassal
          id="massal-karyawan"
          terpilih={terpilih}
          namaDari={namaKaryawan}
          satuan="karyawan"
          kolom={kolomMassal}
          onTerapkan={handleUbahMassal}
          onKosongkan={() => setTerpilih([])}
          sibuk={bulkWorking}
        />
      ) : null}

      {/* Main Full 14-Column Table Container */}
      <div className="bg-slate-900 border border-slate-800 rounded-3xl overflow-hidden shadow-2xl">
        <div className="flex items-center justify-between border-b border-slate-800 px-5 py-3 text-xs font-mono text-slate-400 bg-slate-950/40">
          <span>
            Menampilkan {karyawanTampil.length} karyawan terdaftar (
            {karyawanTampil.filter((k) => k.status_aktif === "Aktif").length}{" "}
            Aktif)
          </span>
          {appliedSearch ? (
            <span className="text-sky-400">
              Pencarian: &quot;{appliedSearch}&quot;
            </span>
          ) : null}
        </div>

        {loading ? (
          <div className="py-20 flex flex-col items-center justify-center space-y-3">
            <div className="w-8 h-8 border-4 border-sky-500 border-t-transparent rounded-full animate-spin"></div>
            <p className="text-xs text-slate-400 font-mono">
              Memuat data karyawan...
            </p>
          </div>
        ) : (
          <div className="overflow-x-auto max-h-[65vh]">
            <table className="w-full min-w-[1950px] text-left text-xs font-mono border-collapse">
              <thead className="bg-slate-950 text-slate-400 sticky top-0 z-20 border-b border-slate-800 shadow-md">
                <tr>
                  {canManage ? (
                    <th className="w-10 p-3.5 bg-slate-950">
                      <input
                        type="checkbox"
                        aria-label="Pilih semua karyawan yang tampil"
                        className="size-4 accent-sky-400"
                        checked={
                          idKaryawanTampil.length > 0 &&
                          idKaryawanTampil.every((id) => terpilih.includes(id))
                        }
                        onChange={() =>
                          setTerpilih((prev) =>
                            alihkanSemuaTampil(prev, idKaryawanTampil),
                          )
                        }
                      />
                    </th>
                  ) : null}
                  <th className="p-3.5 bg-slate-950">ID Unik / NIK</th>
                  <th className="p-3.5 bg-slate-950">Kode</th>
                  <th className="p-3.5 bg-slate-950">Nama Karyawan</th>
                  <th className="p-3.5 bg-slate-950">Divisi</th>
                  <th className="p-3.5 bg-slate-950">Jabatan</th>
                  <th className="p-3.5 bg-slate-950">No. HP</th>
                  <th className="p-3.5 bg-slate-950 text-center">L/P</th>
                  <th className="p-3.5 bg-slate-950">Shift Kerja</th>
                  <th className="p-3.5 bg-slate-950">Status</th>
                  <th className="p-3.5 bg-slate-950">Tgl Daftar</th>
                  <th className="p-3.5 bg-slate-950">Catatan</th>
                  <th className="p-3.5 bg-slate-950">Personil</th>
                  <th className="p-3.5 bg-slate-950">Mulai Aktif</th>
                  <th className="p-3.5 bg-slate-950">Selesai Aktif</th>
                  <th className="p-3.5 bg-slate-950">Status QR</th>
                  <th className="p-3.5 text-center sticky top-0 right-0 bg-slate-950 z-30 border-l border-slate-800/80 shadow-md min-w-[220px]">
                    Aksi
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-800/60 text-slate-300">
                {karyawanTampil.length === 0 ? (
                  <tr>
                    <td
                      colSpan={canManage ? 17 : 16}
                      className="p-12 text-center text-slate-500"
                    >
                      Tidak ada data karyawan yang sesuai dengan filter.
                    </td>
                  </tr>
                ) : (
                  karyawanTampil.map((row) => (
                    <tr
                      key={String(row.id_unik)}
                      className="hover:bg-slate-800/40 transition"
                    >
                      {canManage ? (
                        <td className="w-10 p-3.5">
                          <input
                            type="checkbox"
                            aria-label={`Pilih ${String(row.nama || row.id_unik)}`}
                            className="size-4 accent-sky-400"
                            checked={terpilih.includes(String(row.id_unik))}
                            onChange={() =>
                              setTerpilih((prev) =>
                                alihkanSatu(prev, String(row.id_unik)),
                              )
                            }
                          />
                        </td>
                      ) : null}
                      {/* 1. ID Unik */}
                      <td className="p-3.5 text-sky-400 font-bold whitespace-nowrap">
                        {String(row.id_unik)}
                      </td>
                      {/* 2. Kode Karyawan */}
                      <td className="p-3.5 text-slate-300 whitespace-nowrap">
                        {String(row.kode_karyawan || "-")}
                      </td>
                      {/* 3. Nama */}
                      <td className="p-3.5 text-white font-bold whitespace-nowrap">
                        <span>{String(row.nama)}</span>
                      </td>
                      {/* 4. Divisi */}
                      <td className="p-3.5 text-slate-300 whitespace-nowrap">
                        {String(row.divisi || "-")}
                      </td>
                      {/* 5. Jabatan */}
                      <td className="p-3.5 text-slate-400 whitespace-nowrap">
                        {String(row.jabatan_status || "Staff")}
                      </td>
                      {/* 6. No HP */}
                      <td className="p-3.5 text-slate-300 whitespace-nowrap">
                        {String(row.no_hp || "-")}
                      </td>
                      {/* 7. L/P */}
                      <td className="p-3.5 text-center whitespace-nowrap">
                        <span
                          className={`px-2 py-0.5 rounded text-[10px] font-bold ${
                            row.lp === "P"
                              ? "bg-fuchsia-950 text-fuchsia-300 border border-fuchsia-800"
                              : "bg-blue-950 text-blue-300 border border-blue-800"
                          }`}
                        >
                          {String(row.lp || "L")}
                        </span>
                      </td>
                      {/* 8. Shift */}
                      <td className="p-3.5 text-amber-300 font-semibold whitespace-nowrap">
                        {String(row.nama_shift || "Shift 1 Pagi")}
                      </td>
                      {/* 9. Status Aktif */}
                      <td className="p-3.5 whitespace-nowrap">
                        {canManage && !row.id_keluar ? (
                          <button
                            type="button"
                            onClick={() =>
                              handleToggleStatus(
                                String(row.id_unik),
                                String(row.status_aktif),
                              )
                            }
                            className={`px-2.5 py-1 rounded-full text-[10px] font-bold border transition ${
                              row.status_aktif === "Aktif"
                                ? "bg-emerald-500/20 text-emerald-300 border-emerald-500/40 hover:bg-emerald-500/30"
                                : "bg-rose-500/20 text-rose-300 border-rose-500/40 hover:bg-rose-500/30"
                            }`}
                          >
                            {String(row.status_aktif || "Aktif")}
                          </button>
                        ) : (
                          <span
                            title={
                              row.id_keluar
                                ? "Karyawan sudah keluar. Batalkan proses keluarnya di HRIS untuk mengaktifkannya lagi."
                                : undefined
                            }
                            className={`px-2 py-0.5 rounded text-[10px] font-bold ${
                              row.status_aktif === "Aktif"
                                ? "text-emerald-400"
                                : "text-rose-400"
                            }`}
                          >
                            {row.id_keluar
                              ? `Keluar ${String(row.tanggal_selesai_aktif || "")}`
                              : String(row.status_aktif || "Aktif")}
                          </span>
                        )}
                      </td>
                      {/* 10. Tgl Daftar */}
                      <td className="p-3.5 text-slate-400 whitespace-nowrap">
                        {formatDisplayDate(row.tanggal_daftar)}
                      </td>
                      {/* 11. Catatan */}
                      <td
                        className="p-3.5 text-slate-400 max-w-[160px] truncate"
                        title={String(row.catatan || "")}
                      >
                        {String(row.catatan || "-")}
                      </td>
                      {/* 12. Jenis Personil */}
                      <td className="p-3.5 text-slate-300 whitespace-nowrap">
                        <span className="px-2 py-0.5 bg-slate-800 text-slate-300 border border-slate-700 rounded text-[10px]">
                          {String(row.jenis_personil || "Pegawai")}
                        </span>
                      </td>
                      {/* 13. Mulai Aktif */}
                      <td className="p-3.5 text-emerald-400 whitespace-nowrap">
                        {formatDisplayDate(row.tanggal_mulai_aktif)}
                      </td>
                      {/* 14. Selesai Aktif */}
                      <td className="p-3.5 text-amber-400 whitespace-nowrap">
                        {formatDisplayDate(row.tanggal_selesai_aktif)}
                      </td>
                      {/* 15. Status QR */}
                      <td className="p-3.5 whitespace-nowrap">
                        <span
                          className={`px-2 py-0.5 rounded-md text-[10px] font-semibold border ${
                            String(row.status_qr || "Belum") === "Generated" ||
                            Boolean(row.token_absensi)
                              ? "bg-emerald-500/10 text-emerald-300 border-emerald-500/30"
                              : "bg-amber-500/10 text-amber-300 border-amber-500/30"
                          }`}
                        >
                          {String(row.status_qr || "Belum") === "Generated" ||
                          Boolean(row.token_absensi)
                            ? "Generated"
                            : "Belum"}
                        </span>
                      </td>
                      {/* 16. Aksi */}
                      <td className="p-3.5 text-center whitespace-nowrap sticky right-0 bg-slate-900/95 z-10 border-l border-slate-800/80 min-w-[220px]">
                        <div className="flex items-center justify-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => setDetailKaryawan(row)}
                            className="px-2.5 py-1 bg-slate-800 hover:bg-slate-700 text-sky-300 border border-slate-700 rounded-lg text-xs transition flex items-center gap-1.5"
                          >
                            <Icon name="eye" className="size-3.5" /> Detail
                          </button>
                          {canManage ? (
                            <>
                              <button
                                type="button"
                                onClick={() => void handleShowQr(row)}
                                className="px-2.5 py-1 bg-slate-800 hover:bg-slate-700 text-emerald-300 border border-slate-700 rounded-lg text-xs transition flex items-center gap-1.5"
                              >
                                <Icon name="scanner" className="size-3.5" /> QR
                              </button>
                              <button
                                type="button"
                                onClick={() => openEditModal(row)}
                                className="px-2.5 py-1 bg-slate-800 hover:bg-slate-700 text-amber-300 border border-slate-700 rounded-lg text-xs transition flex items-center gap-1.5"
                              >
                                <Icon name="edit" className="size-3.5" /> Edit
                              </button>
                            </>
                          ) : null}
                        </div>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {canManage ? (
        <div className="text-right">
          <Link
            href="/id-cards"
            className="text-xs font-bold text-sky-300 hover:text-sky-200"
          >
            Buka pembuatan dan cetak ID card →
          </Link>
        </div>
      ) : null}

      {/* DETAIL KARYAWAN MODAL */}
      {detailKaryawan ? (
        <Modal
          title={`Profil Lengkap: ${String(detailKaryawan.nama || "")}`}
          titleId="detail-employee-title"
          onClose={() => setDetailKaryawan(null)}
        >
          <div className="space-y-4 text-xs font-mono">
            {/* Profile Header Box */}
            <div className="p-4 bg-slate-950 rounded-2xl border border-slate-800 flex flex-col sm:flex-row sm:items-center justify-between gap-4">
              <div className="flex items-center gap-4">
                <div className="relative w-20 h-26 sm:w-24 sm:h-32 aspect-[3/4] shrink-0 rounded-xl overflow-hidden bg-slate-900 border-2 border-slate-700/80 shadow-md flex items-center justify-center">
                  {loadingPhoto ? (
                    <div className="animate-pulse bg-slate-800 w-full h-full flex items-center justify-center">
                      <span className="text-[10px] text-slate-500 font-sans">
                        Memuat...
                      </span>
                    </div>
                  ) : detailPhoto ? (
                    /* biome-ignore lint/performance/noImgElement: Data URL base64 photo preview */
                    <img
                      src={detailPhoto}
                      alt={String(detailKaryawan.nama || "Foto Karyawan")}
                      className="w-full h-full object-cover object-top"
                    />
                  ) : (
                    <div className="flex flex-col items-center justify-center text-slate-500 p-2 text-center">
                      <Icon
                        name="user"
                        className="size-8 text-slate-600 mb-1"
                      />
                      <span className="text-[9px] text-slate-400 font-sans">
                        Tanpa Foto
                      </span>
                    </div>
                  )}
                </div>
                <div>
                  <h3 className="text-sm sm:text-base font-bold text-white">
                    {String(detailKaryawan.nama || "-")}
                  </h3>
                  <p className="text-[11px] sm:text-xs text-slate-400 mt-0.5">
                    {String(detailKaryawan.divisi || "-")} •{" "}
                    {String(detailKaryawan.jabatan_status || "Staff")}
                  </p>
                  <p className="text-[11px] text-slate-500 font-mono mt-1">
                    NIK: {String(detailKaryawan.id_unik || "-")}
                  </p>
                </div>
              </div>
              <div className="flex flex-col sm:items-end gap-1">
                <span
                  className={`px-3 py-1 rounded-full text-[10px] font-bold border ${
                    detailKaryawan.status_aktif === "Aktif"
                      ? "bg-emerald-950 text-emerald-300 border-emerald-800"
                      : "bg-rose-950 text-rose-300 border-rose-800"
                  }`}
                >
                  {String(detailKaryawan.status_aktif || "Aktif")}
                </span>
                <span className="text-[10px] text-slate-500">
                  {String(detailKaryawan.jenis_personil || "Pegawai")}
                </span>
              </div>
            </div>

            {/* 14 Attributes Grid */}
            <div className="grid grid-cols-2 sm:grid-cols-3 gap-3">
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  ID Unik / NIK
                </span>
                <span className="text-white font-bold">
                  {String(detailKaryawan.id_unik || "-")}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Kode Karyawan
                </span>
                <span className="text-white font-bold">
                  {String(detailKaryawan.kode_karyawan || "-")}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Nomor HP
                </span>
                <span className="text-white font-bold">
                  {String(detailKaryawan.no_hp || "-")}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Jenis Kelamin
                </span>
                <span className="text-white font-bold">
                  {detailKaryawan.lp === "P" ? "Perempuan" : "Laki-laki"}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Shift Kerja
                </span>
                <span className="text-amber-300 font-bold">
                  {String(detailKaryawan.nama_shift || "Shift 1 Pagi")}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Tanggal Daftar
                </span>
                <span className="text-slate-300 font-bold">
                  {formatDisplayDate(detailKaryawan.tanggal_daftar)}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Mulai Aktif
                </span>
                <span className="text-emerald-400 font-bold">
                  {formatDisplayDate(detailKaryawan.tanggal_mulai_aktif)}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Selesai Aktif
                </span>
                <span className="text-amber-400 font-bold">
                  {formatDisplayDate(detailKaryawan.tanggal_selesai_aktif)}
                </span>
              </div>
              <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
                <span className="text-[10px] text-slate-500 block uppercase">
                  Status QR Token
                </span>
                <span
                  className={`font-bold text-xs ${
                    String(detailKaryawan.status_qr || "Belum") ===
                      "Generated" || Boolean(detailKaryawan.token_absensi)
                      ? "text-emerald-400"
                      : "text-amber-400"
                  }`}
                >
                  {String(detailKaryawan.status_qr || "Belum") ===
                    "Generated" || Boolean(detailKaryawan.token_absensi)
                    ? "Generated"
                    : "Belum"}
                </span>
              </div>
            </div>

            {/* Catatan */}
            <div className="p-3 bg-slate-950/60 rounded-xl border border-slate-800/80">
              <span className="text-[10px] text-slate-500 block uppercase mb-1">
                Catatan Karyawan
              </span>
              <p className="text-slate-300">
                {String(detailKaryawan.catatan || "Tidak ada catatan khusus.")}
              </p>
            </div>

            {/* Modal Bottom Actions */}
            <div className="pt-3 border-t border-slate-800 flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => void handleShowQr(detailKaryawan)}
                  className="px-3 py-1.5 bg-emerald-950 hover:bg-emerald-900 text-emerald-300 rounded-xl font-bold border border-emerald-700/60 flex items-center gap-1.5"
                >
                  <Icon name="scanner" className="size-3.5" /> Lihat QR
                </button>
                {canManage ? (
                  <button
                    type="button"
                    onClick={() => {
                      const row = detailKaryawan;
                      setDetailKaryawan(null);
                      openEditModal(row);
                    }}
                    className="px-3 py-1.5 bg-sky-950 hover:bg-sky-900 text-sky-300 rounded-xl font-bold border border-sky-700/60 flex items-center gap-1.5"
                  >
                    <Icon name="edit" className="size-3.5" /> Edit Data
                  </button>
                ) : null}
              </div>

              <button
                type="button"
                onClick={() => setDetailKaryawan(null)}
                className="px-4 py-1.5 bg-slate-800 hover:bg-slate-700 text-slate-300 rounded-xl font-bold"
              >
                Tutup
              </button>
            </div>
          </div>
        </Modal>
      ) : null}

      {/* QR PREVIEW MODAL */}
      {qrPreview ? (
        <Modal
          title={`QR Token Absensi: ${qrPreview.nama}`}
          titleId="qr-preview-title"
          onClose={() => {
            setQrPreview(null);
            setKonfirmasiGantiToken(false);
          }}
        >
          <div className="flex flex-col items-center gap-4 text-center">
            <Image
              unoptimized
              src={qrPreview.png}
              alt={`QR absensi ${qrPreview.nama}`}
              width={320}
              height={320}
              className="rounded-xl bg-white p-3 shadow-2xl"
            />
            <p className="font-mono text-xs text-slate-400 font-bold">
              NIK: {qrPreview.id}
            </p>
            <button
              type="button"
              onClick={handleSaveQrPng}
              className="rounded-xl bg-sky-700 hover:bg-sky-600 px-5 py-2.5 text-xs font-bold text-on-accent shadow-lg shadow-sky-950 transition"
            >
              📥 Simpan QR sebagai PNG
            </button>
            {canManage ? (
              konfirmasiGantiToken ? (
                <div className="w-full space-y-3 rounded-xl border border-rose-500/30 bg-rose-500/10 p-3 text-left">
                  <p className="text-xs leading-5 text-rose-200">
                    Kartu yang sudah dicetak untuk {qrPreview.nama} langsung
                    tidak bisa dipakai scan. Lanjutkan hanya bila kartunya
                    hilang atau terfoto orang lain, lalu cetak ulang kartunya.
                  </p>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => void handleGantiToken()}
                      className="rounded-xl bg-rose-500 px-4 py-2 text-xs font-bold text-on-accent transition hover:bg-rose-400"
                    >
                      Ganti token
                    </button>
                    <button
                      type="button"
                      onClick={() => setKonfirmasiGantiToken(false)}
                      className="rounded-xl border border-white/10 px-4 py-2 text-xs font-bold text-slate-300"
                    >
                      Batal
                    </button>
                  </div>
                </div>
              ) : (
                <button
                  type="button"
                  onClick={() => setKonfirmasiGantiToken(true)}
                  className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-2 text-xs font-bold text-rose-300 transition hover:bg-rose-500/20"
                >
                  Ganti token kartu
                </button>
              )
            ) : null}
          </div>
        </Modal>
      ) : null}

      {/* ADD / EDIT EMPLOYEE MODAL (ALL 14 FIELDS) */}
      {showModal && canManage ? (
        <Modal
          title={
            isEditing
              ? `Edit Karyawan: ${formData.nama}`
              : "Tambah Karyawan Baru"
          }
          titleId="employee-modal-title"
          descriptionId="employee-modal-description"
          onClose={() => setShowModal(false)}
        >
          <p
            id="employee-modal-description"
            className="mb-4 text-xs leading-5 text-slate-400"
          >
            Lengkapi 14 parameter identitas kerja, kontak, shift, dan masa aktif
            karyawan.
          </p>
          {errorMsg ? (
            <FeedbackBanner tone="error" onDismiss={() => setErrorMsg(null)}>
              {errorMsg}
            </FeedbackBanner>
          ) : null}
          <form
            onSubmit={handleFormSubmit}
            className="space-y-3.5 text-xs font-mono"
          >
            <PersonnelPhotoField
              idUnik={isEditing ? formData.id_unik : undefined}
              nama={formData.nama || "karyawan baru"}
              stagedMode={!isEditing}
              stagedPhoto={stagedPhoto}
              onPhotoStaged={(staged) => setStagedPhoto(staged)}
            />

            {/* ID & Kode */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label
                  htmlFor="employee-id"
                  className="text-slate-400 block mb-1 font-semibold"
                >
                  ID Unik / NIK:
                </label>
                <input
                  id="employee-id"
                  type="text"
                  disabled={isEditing}
                  value={formData.id_unik}
                  onChange={(e) =>
                    setFormData({ ...formData, id_unik: e.target.value })
                  }
                  aria-invalid={!!formErrors.id_unik}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500 disabled:opacity-50"
                />
              </div>
              <div>
                <label
                  htmlFor="employee-code"
                  className="text-slate-400 block mb-1 font-semibold"
                >
                  Kode Karyawan:
                </label>
                <input
                  id="employee-code"
                  type="text"
                  value={formData.kode_karyawan}
                  onChange={(e) =>
                    setFormData({ ...formData, kode_karyawan: e.target.value })
                  }
                  aria-invalid={!!formErrors.kode_karyawan}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                />
              </div>
            </div>

            {/* Nama Lengkap */}
            <div>
              <label
                htmlFor="employee-name"
                className="text-slate-400 block mb-1 font-semibold"
              >
                Nama Lengkap Karyawan:
              </label>
              <input
                id="employee-name"
                type="text"
                value={formData.nama}
                onChange={(e) =>
                  setFormData({ ...formData, nama: e.target.value })
                }
                placeholder="Masukkan nama lengkap..."
                aria-invalid={!!formErrors.nama}
                className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
              />
            </div>

            {/* Organisasi: divisi, jabatan, cabang, atasan (HRIS v36) */}
            <IsianOrganisasi
              nilai={formData}
              onUbah={(perubahan) =>
                setFormData((lama) => ({ ...lama, ...perubahan }))
              }
              calonAtasan={karyawanList
                .filter((row) => row.status_aktif !== "Nonaktif")
                .map((row) => ({
                  id_unik: String(row.id_unik),
                  nama: String(row.nama),
                }))}
              idDiri={isEditing ? formData.id_unik : undefined}
              galatDivisi={formErrors.divisi}
            />
            {formErrors.divisi ? (
              <p className="-mt-2 text-xs text-rose-200">{formErrors.divisi}</p>
            ) : null}

            {/* Gender, Shift & Personil */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div>
                <label
                  htmlFor="employee-gender"
                  className="text-slate-400 block mb-1 font-semibold"
                >
                  Jenis Kelamin:
                </label>
                <select
                  id="employee-gender"
                  value={formData.lp}
                  onChange={(e) =>
                    setFormData({
                      ...formData,
                      lp: e.target.value as "L" | "P",
                    })
                  }
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                >
                  <option value="L">Laki-laki (L)</option>
                  <option value="P">Perempuan (P)</option>
                </select>
              </div>
              <div>
                <label
                  htmlFor="employee-shift"
                  className="text-slate-400 block mb-1 font-semibold"
                >
                  Shift Kerja:
                </label>
                <PilihCari
                  id="employee-shift"
                  value={formData.id_shift}
                  onChange={(e) =>
                    setFormData({
                      ...formData,
                      id_shift: Number(e.target.value),
                    })
                  }
                  aria-invalid={!!formErrors.id_shift}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                >
                  {shiftList.map((s) => (
                    <option key={String(s.id_shift)} value={Number(s.id_shift)}>
                      {String(s.nama_shift)} ({String(s.jam_masuk)} -{" "}
                      {String(s.jam_pulang)})
                    </option>
                  ))}
                </PilihCari>
              </div>
              <div>
                <label
                  htmlFor="employee-personnel"
                  className="text-slate-400 block mb-1 font-semibold"
                >
                  Jenis Personil:
                </label>
                <select
                  id="employee-personnel"
                  value={formData.jenis_personil || "Pegawai"}
                  onChange={(e) =>
                    setFormData({ ...formData, jenis_personil: e.target.value })
                  }
                  disabled={editPunyaKontrak}
                  title={
                    editPunyaKontrak
                      ? "Mengikuti kontrak terakhir di HRIS."
                      : undefined
                  }
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                >
                  <option value="Pegawai">Pegawai</option>
                  <option value="Kontrak">Kontrak</option>
                  <option value="Magang">Magang</option>
                  <option value="Harian">Harian</option>
                </select>
              </div>
            </div>

            {/* No HP, Status Aktif & Tanggal Daftar */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div>
                <label
                  htmlFor="employee-phone"
                  className="mb-1 block text-slate-400 font-semibold"
                >
                  Nomor HP:
                </label>
                <input
                  id="employee-phone"
                  type="tel"
                  value={formData.no_hp}
                  onChange={(event) =>
                    setFormData({ ...formData, no_hp: event.target.value })
                  }
                  placeholder="08xxxxxxxxxx"
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                />
              </div>
              <div>
                <label
                  htmlFor="employee-status"
                  className="mb-1 block text-slate-400 font-semibold"
                >
                  Status Keaktifan:
                </label>
                <select
                  id="employee-status"
                  value={formData.status_aktif || "Aktif"}
                  onChange={(e) =>
                    setFormData({
                      ...formData,
                      status_aktif: e.target.value as "Aktif" | "Nonaktif",
                    })
                  }
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                >
                  <option value="Aktif">Aktif</option>
                  <option value="Nonaktif">Nonaktif</option>
                </select>
              </div>
              <div>
                <label
                  htmlFor="employee-reg-date"
                  className="mb-1 block text-slate-400 font-semibold"
                >
                  Tanggal Masuk:
                </label>
                <input
                  id="employee-reg-date"
                  type="date"
                  value={formData.tanggal_daftar || ""}
                  onChange={(e) => {
                    const nextDaftar = e.target.value;
                    setFormData({
                      ...formData,
                      tanggal_daftar: nextDaftar,
                    });
                    setFormErrors((prev) => {
                      const next = { ...prev };
                      delete next.tanggal_daftar;
                      delete next.tanggal_mulai_aktif;
                      return next;
                    });
                  }}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                />
                {formErrors.tanggal_daftar ? (
                  <p className="mt-1 text-[11px] text-rose-400">
                    {formErrors.tanggal_daftar}
                  </p>
                ) : null}
              </div>
            </div>

            {/* Tanggal Mulai & Selesai Aktif */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label
                  htmlFor="employee-start-date"
                  className="mb-1 block text-slate-400 font-semibold"
                >
                  Tanggal Mulai Aktif:
                </label>
                <input
                  id="employee-start-date"
                  type="date"
                  min={formData.tanggal_daftar || undefined}
                  value={formData.tanggal_mulai_aktif || ""}
                  onChange={(e) => {
                    setFormData({
                      ...formData,
                      tanggal_mulai_aktif: e.target.value,
                    });
                    setFormErrors((prev) => {
                      const next = { ...prev };
                      delete next.tanggal_mulai_aktif;
                      delete next.tanggal_selesai_aktif;
                      return next;
                    });
                  }}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                />
                {formErrors.tanggal_mulai_aktif ? (
                  <p className="mt-1 text-[11px] text-rose-400">
                    {formErrors.tanggal_mulai_aktif}
                  </p>
                ) : null}
              </div>
              <div>
                <label
                  htmlFor="employee-end-date"
                  className="mb-1 block text-slate-400 font-semibold"
                >
                  Tanggal Selesai Aktif (Opsional):
                </label>
                <input
                  id="employee-end-date"
                  type="date"
                  min={
                    formData.tanggal_mulai_aktif ||
                    formData.tanggal_daftar ||
                    undefined
                  }
                  value={formData.tanggal_selesai_aktif || ""}
                  onChange={(e) => {
                    setFormData({
                      ...formData,
                      tanggal_selesai_aktif: e.target.value,
                    });
                    setFormErrors((prev) => {
                      const next = { ...prev };
                      delete next.tanggal_selesai_aktif;
                      return next;
                    });
                  }}
                  className="min-h-10 w-full rounded-xl border border-slate-800 bg-slate-950 px-3 text-white outline-none focus:border-sky-500"
                />
                {formErrors.tanggal_selesai_aktif ? (
                  <p className="mt-1 text-[11px] text-rose-400">
                    {formErrors.tanggal_selesai_aktif}
                  </p>
                ) : null}
              </div>
            </div>

            {/* Catatan */}
            <div>
              <label
                htmlFor="employee-notes"
                className="mb-1 block text-slate-400 font-semibold"
              >
                Catatan:
              </label>
              <textarea
                id="employee-notes"
                value={formData.catatan}
                onChange={(event) =>
                  setFormData({ ...formData, catatan: event.target.value })
                }
                rows={2}
                placeholder="Catatan tambahan karyawan..."
                className="w-full rounded-xl border border-slate-800 bg-slate-950 px-3 py-2 text-white outline-none focus:border-sky-500"
              />
            </div>

            <div className="pt-3 border-t border-slate-800 flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowModal(false)}
                className="px-4 py-2 bg-slate-800 text-slate-300 rounded-xl font-semibold hover:bg-slate-700"
              >
                Batal
              </button>
              <button
                type="submit"
                className="px-5 py-2 bg-sky-600 text-white rounded-xl font-bold hover:bg-sky-500 shadow-md shadow-sky-950 transition"
              >
                {isEditing ? "Simpan Perubahan" : "Tambah Karyawan"}
              </button>
            </div>
          </form>
        </Modal>
      ) : null}
    </AppShell>
  );
}
