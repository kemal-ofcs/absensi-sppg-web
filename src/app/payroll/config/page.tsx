"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppShell } from "@/components/AppShell";
import { FeedbackBanner } from "@/components/ui/FeedbackBanner";
import { Icon } from "@/components/ui/Icon";
import { konfirmasiData } from "@/components/ui/KonfirmasiData";
import { MemuatHalaman } from "@/components/ui/MemuatHalaman";
import { Modal } from "@/components/ui/Modal";
import { PageHeader } from "@/components/ui/PageHeader";
import { PilihCari } from "@/components/ui/PilihCari";
import { QuickActionGrid } from "@/components/ui/QuickActionGrid";
import { TabBar } from "@/components/ui/TabBar";
import { hasPermission } from "@/lib/auth/access";
import {
  type BasisPersen,
  DAILY_RATE_MAX,
  DAILY_RATE_MIN,
  PTKP_STATUSES,
  type SalaryType,
} from "@/lib/constants/payroll";
import { useAuth } from "@/lib/context/AuthContext";
import { getDaftarKaryawan } from "@/lib/gateways/employee";
import { ambilOrganisasi, type Cabang } from "@/lib/gateways/hris";
import {
  deletePayrollComponent,
  deleteSalaryConfig,
  getPayrollComponents,
  getSalaryConfigs,
  type PayrollComponentRow,
  type SalaryConfigRow,
  savePayrollComponent,
  saveSalaryConfig,
  saveSalaryConfigsBulk,
} from "@/lib/gateways/payroll";
import { syncNow } from "@/lib/gateways/sync-status";
import { useHydrated } from "@/lib/hooks/useHydrated";
import { tanggalTampil } from "@/lib/validations/tutup-buku";

const IDR = new Intl.NumberFormat("id-ID", {
  style: "currency",
  currency: "IDR",
  maximumFractionDigits: 0,
});

export default function PayrollConfigPage() {
  const isHydrated = useHydrated();
  const router = useRouter();
  const { user, isAuthenticated, isLoading: authLoading } = useAuth();

  const [activeTab, setActiveTab] = useState<"salary" | "components">("salary");

  // Salary configs state
  const [salaryConfigs, setSalaryConfigs] = useState<SalaryConfigRow[]>([]);
  const [employees, setEmployees] = useState<Record<string, unknown>[]>([]);
  const [branches, setBranches] = useState<Cabang[]>([]);
  const [salarySearch, setSalarySearch] = useState("");
  const [loadingSalary, setLoadingSalary] = useState(true);
  const [modalSalaryOpen, setModalSalaryOpen] = useState(false);
  const [draftSalary, setDraftSalary] = useState<Partial<SalaryConfigRow>>({
    id_karyawan: "",
    salary_type: "HOURLY",
    rate_per_hour: 25000,
    daily_rate: 0,
    ptkp_status: "TK/0",
    effective_date: new Date().toLocaleDateString("en-CA"),
  });

  // Tambah massal rate gaji (HOURLY & FLAT_DAILY)
  const [modalBulkOpen, setModalBulkOpen] = useState(false);
  const [bulkDraft, setBulkDraft] = useState<{
    salary_type: SalaryType;
    rate_per_hour: number;
    daily_rate: number;
    ptkp_status: string;
    effective_date: string;
    jenis_personil: string;
    divisi: string;
    id_cabang: string;
    only_missing: boolean;
  }>({
    salary_type: "HOURLY",
    rate_per_hour: 25000,
    daily_rate: 150000,
    ptkp_status: "",
    effective_date: new Date().toLocaleDateString("en-CA"),
    jenis_personil: "",
    divisi: "",
    id_cabang: "",
    only_missing: true,
  });
  const isSubmittingBulkRef = useRef(false);
  const [isSubmittingBulk, setIsSubmittingBulk] = useState(false);

  // Components state
  const [components, setComponents] = useState<PayrollComponentRow[]>([]);
  const [loadingComponents, setLoadingComponents] = useState(true);
  const [modalCompOpen, setModalCompOpen] = useState(false);
  const [draftComp, setDraftComp] = useState<Partial<PayrollComponentRow>>({
    name: "",
    category: "ALLOWANCE",
    calc_type: "FIXED",
    default_value: 0,
    applies_to: "ALL",
    is_active: 1,
    dasar_bpjs: 0,
    basis_persen: "BASIC",
  });

  const [feedback, setFeedback] = useState<{
    type: "success" | "error";
    message: string;
  } | null>(null);

  const loadSalaryData = useCallback(async () => {
    setLoadingSalary(true);
    try {
      const [configs, empList, orgData] = await Promise.all([
        getSalaryConfigs(salarySearch),
        getDaftarKaryawan(),
        ambilOrganisasi().catch(() => null),
      ]);
      setSalaryConfigs(configs);
      setEmployees(empList);
      if (orgData?.cabang) setBranches(orgData.cabang);
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal memuat data rate gaji.",
      });
    } finally {
      setLoadingSalary(false);
    }
  }, [salarySearch]);

  const loadComponentsData = useCallback(async () => {
    setLoadingComponents(true);
    try {
      const data = await getPayrollComponents();
      setComponents(data);
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal memuat komponen payroll.",
      });
    } finally {
      setLoadingComponents(false);
    }
  }, []);

  useEffect(() => {
    if (!isHydrated || authLoading) return;
    if (!isAuthenticated) {
      router.push("/login");
      return;
    }
    if (!hasPermission(user, "payroll.config.manage")) {
      router.push("/payroll");
      return;
    }
    void loadSalaryData();
    void loadComponentsData();
  }, [
    isHydrated,
    authLoading,
    isAuthenticated,
    user,
    router,
    loadSalaryData,
    loadComponentsData,
  ]);

  useEffect(() => {
    const handleSync = () => {
      void loadSalaryData();
      void loadComponentsData();
    };
    window.addEventListener("sppg:sync-completed", handleSync);
    return () => window.removeEventListener("sppg:sync-completed", handleSync);
  }, [loadSalaryData, loadComponentsData]);

  const [isSyncing, setIsSyncing] = useState(false);

  const handleReload = async () => {
    setIsSyncing(true);
    try {
      await syncNow();
    } catch {
      // Ignore
    } finally {
      await Promise.all([loadSalaryData(), loadComponentsData()]);
      setIsSyncing(false);
    }
  };

  const handleSaveSalary = async (e: React.FormEvent) => {
    e.preventDefault();
    const lanjut = await konfirmasiData([
      {
        label: "Karyawan",
        nilai: String(
          employees.find(
            (emp) => String(emp.id_unik) === draftSalary.id_karyawan,
          )?.nama ?? draftSalary.id_karyawan,
        ),
      },
      {
        label: "Skema",
        nilai:
          draftSalary.salary_type === "FLAT_DAILY"
            ? "Gaji harian tetap"
            : "Per jam",
      },
      {
        label: "Tarif",
        nilai:
          draftSalary.salary_type === "FLAT_DAILY"
            ? `${IDR.format(draftSalary.daily_rate ?? 0)}/hari`
            : `${IDR.format(draftSalary.rate_per_hour ?? 0)}/jam`,
      },
      { label: "Status PTKP", nilai: draftSalary.ptkp_status },
      {
        label: "Berlaku mulai",
        nilai: tanggalTampil(draftSalary.effective_date ?? ""),
      },
    ]);
    if (!lanjut) return;
    try {
      await saveSalaryConfig(draftSalary);
      setModalSalaryOpen(false);
      setFeedback({
        type: "success",
        message: "Rate gaji karyawan berhasil disimpan.",
      });
      await loadSalaryData();
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal menyimpan rate gaji.",
      });
    }
  };

  const activeEmployees = useMemo(
    () =>
      employees.filter(
        (emp) => String(emp.status_aktif ?? "Aktif") === "Aktif",
      ),
    [employees],
  );
  const divisions = useMemo(
    () =>
      [
        ...new Set(
          activeEmployees
            .map((emp) => String(emp.divisi ?? "").trim())
            .filter(Boolean),
        ),
      ].sort(),
    [activeEmployees],
  );
  const personnelTypes = useMemo(
    () =>
      [
        ...new Set(
          activeEmployees
            .map((emp) => String(emp.jenis_personil ?? "").trim())
            .filter(Boolean),
        ),
      ].sort(),
    [activeEmployees],
  );
  const configuredEmployeeIds = useMemo(
    () => new Set(salaryConfigs.map((cfg) => cfg.id_karyawan)),
    [salaryConfigs],
  );
  const bulkMatchedEmployees = useMemo(
    () =>
      activeEmployees.filter((emp) => {
        if (
          bulkDraft.jenis_personil &&
          String(emp.jenis_personil ?? "")
            .trim()
            .toLowerCase() !== bulkDraft.jenis_personil.toLowerCase()
        ) {
          return false;
        }
        if (
          bulkDraft.divisi &&
          String(emp.divisi ?? "").trim() !== bulkDraft.divisi
        ) {
          return false;
        }
        if (
          bulkDraft.id_cabang &&
          String(emp.id_cabang ?? "").trim() !== bulkDraft.id_cabang
        ) {
          return false;
        }
        return true;
      }),
    [
      activeEmployees,
      bulkDraft.jenis_personil,
      bulkDraft.divisi,
      bulkDraft.id_cabang,
    ],
  );
  const bulkTargetCount = useMemo(
    () =>
      bulkDraft.only_missing
        ? bulkMatchedEmployees.filter(
            (emp) => !configuredEmployeeIds.has(String(emp.id_unik)),
          ).length
        : bulkMatchedEmployees.length,
    [bulkDraft.only_missing, bulkMatchedEmployees, configuredEmployeeIds],
  );
  const bulkSkippedPreview = bulkMatchedEmployees.length - bulkTargetCount;

  const handleBulkApply = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isSubmittingBulkRef.current) return;
    const branchName =
      branches.find((b) => b.id_cabang === bulkDraft.id_cabang)?.nama ??
      bulkDraft.id_cabang;
    const scopeParts = [
      bulkDraft.jenis_personil ? `Jenis: ${bulkDraft.jenis_personil}` : "",
      bulkDraft.divisi ? `Divisi: ${bulkDraft.divisi}` : "",
      bulkDraft.id_cabang ? `Cabang: ${branchName}` : "",
    ].filter(Boolean);
    const lanjut = await konfirmasiData([
      {
        label: "Cakupan",
        nilai:
          scopeParts.length > 0
            ? scopeParts.join(" · ")
            : "Semua karyawan aktif",
      },
      {
        label: "Skema",
        nilai:
          bulkDraft.salary_type === "FLAT_DAILY"
            ? "Gaji harian tetap"
            : "Per jam + lembur",
      },
      {
        label: "Tarif",
        nilai:
          bulkDraft.salary_type === "FLAT_DAILY"
            ? `${IDR.format(bulkDraft.daily_rate)}/hari`
            : `${IDR.format(bulkDraft.rate_per_hour)}/jam`,
      },
      {
        label: "Status PTKP",
        nilai:
          bulkDraft.ptkp_status || "Pertahankan PTKP terakhir (bawaan TK/0)",
      },
      {
        label: "Mode",
        nilai: bulkDraft.only_missing
          ? "Hanya yang belum punya rate"
          : "Timpa karyawan yang sudah punya rate",
      },
      {
        label: "Berlaku mulai",
        nilai: tanggalTampil(bulkDraft.effective_date),
      },
      {
        label: "Perkiraan diterapkan",
        nilai: `${bulkTargetCount} karyawan${bulkSkippedPreview > 0 ? ` (${bulkSkippedPreview} dilewati)` : ""}`,
      },
    ]);
    if (!lanjut) return;
    isSubmittingBulkRef.current = true;
    setIsSubmittingBulk(true);
    try {
      const res = await saveSalaryConfigsBulk({
        salary_type: bulkDraft.salary_type,
        rate_per_hour:
          bulkDraft.salary_type === "HOURLY" ? bulkDraft.rate_per_hour : 0,
        daily_rate:
          bulkDraft.salary_type === "FLAT_DAILY" ? bulkDraft.daily_rate : 0,
        ptkp_status: bulkDraft.ptkp_status,
        effective_date: bulkDraft.effective_date,
        jenis_personil: bulkDraft.jenis_personil || null,
        divisi: bulkDraft.divisi || null,
        id_cabang: bulkDraft.id_cabang || null,
        overwrite_existing: !bulkDraft.only_missing,
      });
      setModalBulkOpen(false);
      setFeedback({
        type: "success",
        message:
          res.total_applied > 0
            ? `Rate gaji diterapkan ke ${res.total_applied} karyawan${res.total_skipped > 0 ? ` (${res.total_skipped} dilewati karena sudah punya rate)` : ""}.`
            : `Tidak ada perubahan: seluruh ${res.total_skipped} karyawan pada cakupan ini sudah punya rate gaji.`,
      });
      await loadSalaryData();
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error
            ? err.message
            : "Gagal menerapkan rate gaji massal.",
      });
    } finally {
      isSubmittingBulkRef.current = false;
      setIsSubmittingBulk(false);
    }
  };

  const handleDeleteSalary = async (id: string, name: string) => {
    if (!confirm(`Hapus rate gaji untuk "${name}"?`)) return;
    try {
      await deleteSalaryConfig(id);
      setFeedback({
        type: "success",
        message: `Rate gaji untuk "${name}" berhasil dihapus.`,
      });
      await loadSalaryData();
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal menghapus rate gaji.",
      });
    }
  };

  const handleSaveComponent = async (e: React.FormEvent) => {
    e.preventDefault();
    const lanjut = await konfirmasiData([
      { label: "Nama komponen", nilai: draftComp.name },
      {
        label: "Kategori",
        nilai: draftComp.category === "ALLOWANCE" ? "Tunjangan" : "Potongan",
      },
      {
        label: "Nilai",
        nilai:
          draftComp.calc_type === "FIXED"
            ? IDR.format(draftComp.default_value ?? 0)
            : `${draftComp.default_value ?? 0}% (${draftComp.basis_persen === "GROSS" ? "Total Bruto" : "Gaji Pokok"})`,
      },
      {
        label: "Penerima",
        nilai:
          draftComp.applies_to === "ALL"
            ? "Semua karyawan"
            : String(
                employees.find(
                  (emp) => String(emp.id_unik) === String(draftComp.applies_to),
                )?.nama ?? String(draftComp.applies_to),
              ),
      },
      ...(draftComp.category === "ALLOWANCE"
        ? [
            {
              label: "Dasar BPJS",
              nilai:
                draftComp.dasar_bpjs === 1 ? "Ya, tunjangan tetap" : "Tidak",
            },
          ]
        : []),
    ]);
    if (!lanjut) return;
    try {
      await savePayrollComponent(draftComp);
      setModalCompOpen(false);
      setFeedback({
        type: "success",
        message: "Komponen payroll berhasil disimpan.",
      });
      await loadComponentsData();
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal menyimpan komponen.",
      });
    }
  };

  const handleDeleteComponent = async (id: string) => {
    if (!confirm("Apakah Anda yakin ingin menghapus komponen ini?")) return;
    try {
      await deletePayrollComponent(id);
      setFeedback({ type: "success", message: "Komponen berhasil dihapus." });
      await loadComponentsData();
    } catch (err: unknown) {
      setFeedback({
        type: "error",
        message:
          err instanceof Error ? err.message : "Gagal menghapus komponen.",
      });
    }
  };

  if (!isHydrated || authLoading) {
    return <MemuatHalaman />;
  }

  return (
    <AppShell contentClassName="w-full space-y-6 px-4 py-6 sm:px-6 md:py-8 lg:px-8">
      <div className="space-y-6">
        <PageHeader
          eyebrow="Konfigurasi"
          title="Konfigurasi Penggajian"
          description="Pengaturan gaji per jam atau harian tetap per karyawan, komponen tunjangan/potongan, aturan lembur & pajak."
          actions={
            <div className="flex flex-wrap gap-2">
              <button
                type="button"
                onClick={() => void handleReload()}
                disabled={isSyncing || loadingSalary || loadingComponents}
                className="px-4 py-2 text-sm font-semibold rounded-lg bg-slate-800 text-slate-200 hover:bg-slate-700 transition flex items-center gap-2 border border-slate-700 disabled:opacity-50"
              >
                <Icon
                  name="refresh"
                  className={`w-4 h-4 ${isSyncing ? "animate-spin" : ""}`}
                />
                {isSyncing ? "Menyinkronkan..." : "Muat Ulang"}
              </button>
              <Link
                href="/payroll"
                className="px-4 py-2 text-sm font-semibold rounded-lg bg-slate-800 text-slate-200 hover:bg-slate-700 transition flex items-center gap-2 border border-slate-700"
              >
                <Icon name="arrow-left" className="w-4 h-4" />
                Kembali ke Dashboard
              </Link>
            </div>
          }
        />

        {feedback ? (
          <FeedbackBanner
            tone={feedback.type}
            onDismiss={() => setFeedback(null)}
          >
            {feedback.message}
          </FeedbackBanner>
        ) : null}

        {/* Sub-modul Navigasi */}
        <QuickActionGrid
          kolom={3}
          tiles={[
            {
              href: "/payroll/config/overtime-rules",
              icon: "clock",
              title: "Jenjang Lembur PP 35/2021",
              subtitle: "Pengali Hari Kerja vs Hari Libur",
            },
            {
              href: "/payroll/config/tax-rules",
              icon: "document",
              title: "PPh 21 (TER & Pasal 17)",
              subtitle: "Tarif Efektif PMK 168/2023 & UU HPP",
            },
            {
              href: "/payroll/config/bpjs-rules",
              icon: "users",
              title: "Aturan Iuran BPJS",
              subtitle: "JHT, JP, JKK, JKM, BPJS Kesehatan",
            },
          ]}
        />

        <TabBar
          ariaLabel="Bagian konfigurasi gaji"
          idPrefix="konfigurasi-gaji"
          panelId="panel-konfigurasi-gaji"
          value={activeTab}
          onChange={setActiveTab}
          tabs={[
            {
              id: "salary",
              label: `Rate Gaji Karyawan (${salaryConfigs.length})`,
            },
            {
              id: "components",
              label: `Komponen Tunjangan & Potongan (${components.length})`,
            },
          ]}
        />

        {/* Tab Content: Salary */}
        {activeTab === "salary" && (
          <div className="space-y-4">
            <div className="flex flex-wrap justify-between items-center gap-2">
              <input
                id="salary-search-input"
                type="text"
                placeholder="Cari nama karyawan..."
                value={salarySearch}
                onChange={(e) => setSalarySearch(e.target.value)}
                className="px-3 py-1.5 text-sm bg-slate-800 border border-slate-700 rounded-lg text-slate-200 w-full sm:w-64 min-w-0 focus:outline-none focus:border-sky-500"
              />
              <div className="flex flex-wrap gap-2">
                <button
                  id="bulk-salary-button"
                  type="button"
                  onClick={() => {
                    setBulkDraft({
                      salary_type: "HOURLY",
                      rate_per_hour: 25000,
                      daily_rate: 150000,
                      ptkp_status: "",
                      effective_date: new Date().toLocaleDateString("en-CA"),
                      jenis_personil: "",
                      divisi: "",
                      id_cabang: "",
                      only_missing: true,
                    });
                    setModalBulkOpen(true);
                  }}
                  className="px-3 py-1.5 bg-slate-800 hover:bg-slate-700 text-amber-200 border border-amber-500/40 rounded-lg text-xs font-semibold flex items-center gap-1.5"
                >
                  <Icon name="users" className="w-3.5 h-3.5" />
                  Tambah Massal
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setDraftSalary({
                      id_karyawan: employees[0]?.id_unik
                        ? String(employees[0].id_unik)
                        : "",
                      salary_type: "HOURLY",
                      rate_per_hour: 25000,
                      daily_rate: 0,
                      ptkp_status: "TK/0",
                      effective_date: new Date().toLocaleDateString("en-CA"),
                    });
                    setModalSalaryOpen(true);
                  }}
                  className="px-3 py-1.5 bg-sky-600 hover:bg-sky-500 text-white rounded-lg text-xs font-semibold flex items-center gap-1.5"
                >
                  <Icon name="plus" className="w-3.5 h-3.5" />
                  Atur Rate Karyawan
                </button>
              </div>
            </div>

            <div className="overflow-x-auto rounded-xl border border-slate-800 bg-slate-900/60">
              <table className="w-full text-left text-sm text-slate-300">
                <thead className="bg-slate-800/80 text-xs font-semibold uppercase text-slate-400 border-b border-slate-700/60">
                  <tr>
                    <th className="py-3 px-4">Karyawan / ID</th>
                    <th className="py-3 px-4 text-right">Skema & Tarif</th>
                    <th className="py-3 px-4 text-center">Status PTKP</th>
                    <th className="py-3 px-4">Tanggal Efektif</th>
                    <th className="py-3 px-4">Diatur Oleh</th>
                    <th className="py-3 px-4 text-center">Aksi</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-800">
                  {loadingSalary ? (
                    <tr>
                      <td
                        colSpan={6}
                        className="py-8 text-center text-slate-500"
                      >
                        Memuat data rate gaji...
                      </td>
                    </tr>
                  ) : salaryConfigs.length === 0 ? (
                    <tr>
                      <td
                        colSpan={6}
                        className="py-8 text-center text-slate-500"
                      >
                        Belum ada rate gaji karyawan yang diatur.
                      </td>
                    </tr>
                  ) : (
                    salaryConfigs.map((cfg) => {
                      const emp = employees.find(
                        (e) => String(e.id_unik) === cfg.id_karyawan,
                      );
                      return (
                        <tr
                          key={cfg.id}
                          className="hover:bg-slate-800/40 transition"
                        >
                          <td className="py-3 px-4 font-medium text-slate-200">
                            <div>
                              {emp ? String(emp.nama) : cfg.id_karyawan}
                            </div>
                            <div className="text-xs text-slate-500">
                              {cfg.id_karyawan}
                            </div>
                          </td>
                          <td className="py-3 px-4 text-right">
                            {cfg.salary_type === "FLAT_DAILY" ? (
                              <>
                                <div className="font-mono font-bold text-amber-200">
                                  {IDR.format(cfg.daily_rate)} / hari
                                </div>
                                <div className="text-[11px] text-slate-500">
                                  Harian tetap, tanpa lembur
                                </div>
                              </>
                            ) : (
                              <>
                                <div className="font-mono font-bold text-sky-400">
                                  {IDR.format(cfg.rate_per_hour)} / jam
                                </div>
                                <div className="text-[11px] text-slate-500">
                                  Per jam + lembur
                                </div>
                              </>
                            )}
                          </td>
                          <td className="py-3 px-4 text-center font-semibold text-slate-300">
                            <span className="px-2 py-0.5 bg-slate-800 border border-slate-700 rounded text-xs">
                              {cfg.ptkp_status}
                            </span>
                          </td>
                          <td className="py-3 px-4 text-slate-400 text-xs font-mono">
                            {cfg.effective_date}
                          </td>
                          <td className="py-3 px-4 text-slate-400 text-xs">
                            {cfg.created_by}
                          </td>
                          <td className="py-3 px-4 text-center">
                            <div className="flex items-center justify-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => {
                                  setDraftSalary(cfg);
                                  setModalSalaryOpen(true);
                                }}
                                className="px-2 py-1 text-xs bg-slate-800 hover:bg-slate-700 text-sky-400 rounded border border-slate-700 transition"
                              >
                                Edit
                              </button>
                              <button
                                type="button"
                                onClick={() => {
                                  const name = emp
                                    ? String(emp.nama)
                                    : cfg.id_karyawan;
                                  handleDeleteSalary(cfg.id, name);
                                }}
                                className="px-2 py-1 text-xs bg-rose-950/40 hover:bg-rose-900/60 text-rose-300 rounded border border-rose-800/40 transition"
                              >
                                Hapus
                              </button>
                            </div>
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>
        )}

        {/* Tab Content: Components */}
        {activeTab === "components" && (
          <div className="space-y-4">
            <div className="flex justify-between items-center">
              <div className="text-xs text-slate-500">
                Komponen tunjangan dan potongan tambahan per periode payroll.
              </div>
              <button
                type="button"
                onClick={() => {
                  setDraftComp({
                    name: "",
                    category: "ALLOWANCE",
                    calc_type: "FIXED",
                    default_value: 0,
                    applies_to: "ALL",
                    is_active: 1,
                    dasar_bpjs: 0,
                    basis_persen: "BASIC",
                  });
                  setModalCompOpen(true);
                }}
                className="px-3 py-1.5 bg-sky-600 hover:bg-sky-500 text-white rounded-lg text-xs font-semibold flex items-center gap-1.5"
              >
                <Icon name="plus" className="w-3.5 h-3.5" />
                Tambah Komponen
              </button>
            </div>

            <div className="overflow-x-auto rounded-xl border border-slate-800 bg-slate-900/60">
              <table className="w-full text-left text-sm text-slate-300">
                <thead className="bg-slate-800/80 text-xs font-semibold uppercase text-slate-400 border-b border-slate-700/60">
                  <tr>
                    <th className="py-3 px-4">Nama Komponen</th>
                    <th className="py-3 px-4 text-center">Kategori</th>
                    <th className="py-3 px-4 text-center">Tipe Kalkulasi</th>
                    <th className="py-3 px-4 text-right">Nilai Default</th>
                    <th className="py-3 px-4">Penerima</th>
                    <th className="py-3 px-4 text-center">Aksi</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-800">
                  {loadingComponents ? (
                    <tr>
                      <td
                        colSpan={6}
                        className="py-8 text-center text-slate-500"
                      >
                        Memuat data komponen...
                      </td>
                    </tr>
                  ) : components.length === 0 ? (
                    <tr>
                      <td
                        colSpan={6}
                        className="py-8 text-center text-slate-500"
                      >
                        Belum ada komponen tunjangan atau potongan.
                      </td>
                    </tr>
                  ) : (
                    components.map((comp) => (
                      <tr
                        key={comp.id}
                        className="hover:bg-slate-800/40 transition"
                      >
                        <td className="py-3 px-4 font-semibold text-slate-200">
                          {comp.name}
                        </td>
                        <td className="py-3 px-4 text-center">
                          <span
                            className={`px-2 py-0.5 rounded text-[11px] font-semibold border ${
                              comp.category === "ALLOWANCE"
                                ? "bg-emerald-500/10 text-emerald-400 border-emerald-500/30"
                                : "bg-rose-500/10 text-rose-400 border-rose-500/30"
                            }`}
                          >
                            {comp.category === "ALLOWANCE"
                              ? "Tunjangan"
                              : "Potongan"}
                          </span>
                        </td>
                        <td className="py-3 px-4 text-center text-xs font-mono text-slate-400">
                          {comp.calc_type === "FIXED"
                            ? "Nominal Tetap"
                            : comp.basis_persen === "GROSS"
                              ? "Persentase (Total Bruto)"
                              : "Persentase (Gaji Pokok)"}
                        </td>
                        <td className="py-3 px-4 text-right font-mono font-bold text-slate-200">
                          {comp.calc_type === "FIXED"
                            ? IDR.format(comp.default_value)
                            : `${comp.default_value}%`}
                        </td>
                        <td className="py-3 px-4 text-xs text-slate-400">
                          {comp.applies_to === "ALL"
                            ? "Semua Karyawan"
                            : String(
                                employees.find(
                                  (emp) =>
                                    String(emp.id_unik) === comp.applies_to,
                                )?.nama ?? comp.applies_to,
                              )}
                        </td>
                        <td className="py-3 px-4 text-center space-x-2">
                          <button
                            type="button"
                            onClick={() => {
                              setDraftComp(comp);
                              setModalCompOpen(true);
                            }}
                            className="px-2 py-1 text-xs bg-slate-800 hover:bg-slate-700 text-sky-400 rounded border border-slate-700"
                          >
                            Edit
                          </button>
                          <button
                            type="button"
                            onClick={() => handleDeleteComponent(comp.id)}
                            className="px-2 py-1 text-xs bg-slate-800 hover:bg-slate-700 text-rose-400 rounded border border-slate-700"
                          >
                            Hapus
                          </button>
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>
        )}

        {/* Modal Form Salary Config */}
        {modalSalaryOpen ? (
          <Modal
            title="Atur Rate Gaji Karyawan"
            titleId="modal-salary-config"
            onClose={() => setModalSalaryOpen(false)}
          >
            <form
              onSubmit={handleSaveSalary}
              className="space-y-4 text-sm text-slate-300"
            >
              <div>
                <label
                  htmlFor="salary-employee-select"
                  className="block text-xs font-semibold text-slate-400 uppercase mb-1"
                >
                  <span>Pilih Karyawan</span>
                  <PilihCari
                    id="salary-employee-select"
                    value={draftSalary.id_karyawan}
                    onChange={(e) =>
                      setDraftSalary((prev) => ({
                        ...prev,
                        id_karyawan: e.target.value,
                      }))
                    }
                    // Rate unik per (karyawan, tanggal berlaku) dan kedua
                    // backend meng-upsert lewat kunci itu: mengganti salah
                    // satunya pada baris yang sudah ada selalu gagal (bentrok
                    // PK). Rate baru untuk tanggal lain = tambah rate baru.
                    disabled={Boolean(draftSalary.id)}
                    required
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="">-- Pilih Karyawan --</option>
                    {employees.map((emp) => (
                      <option
                        key={String(emp.id_unik)}
                        value={String(emp.id_unik)}
                      >
                        {String(emp.nama)} (
                        {emp.divisi ? String(emp.divisi) : "Divisi -"} |{" "}
                        {String(emp.id_unik)})
                      </option>
                    ))}
                  </PilihCari>
                </label>
              </div>

              <div>
                <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                  <span>Skema Gaji</span>
                  <select
                    id="salary-type-select"
                    value={draftSalary.salary_type ?? "HOURLY"}
                    onChange={(e) => {
                      const salaryType = e.target.value as
                        | "HOURLY"
                        | "FLAT_DAILY";
                      setDraftSalary((prev) => ({
                        ...prev,
                        salary_type: salaryType,
                        // Hanya satu tarif yang bermakna per skema.
                        rate_per_hour:
                          salaryType === "FLAT_DAILY"
                            ? 0
                            : prev.rate_per_hour || 25000,
                        daily_rate:
                          salaryType === "FLAT_DAILY"
                            ? prev.daily_rate || 150000
                            : 0,
                      }));
                    }}
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="HOURLY">Per Jam + Lembur</option>
                    <option value="FLAT_DAILY">
                      Harian Tetap (tanpa lembur & potongan jam)
                    </option>
                  </select>
                </label>
                {draftSalary.salary_type === "FLAT_DAILY" ? (
                  <p className="mt-1 text-xs text-slate-500">
                    Dibayar per tanggal berstatus Hadir, berapa pun jam
                    kerjanya. Lembur, BPJS, PPh 21, dan komponen umum tidak
                    dihitung; komponen khusus karyawan ini (mis. kasbon) tetap
                    berlaku.
                  </p>
                ) : null}
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div className="min-w-0">
                  {draftSalary.salary_type === "FLAT_DAILY" ? (
                    <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                      <span>Tarif Harian (Rp / Hari)</span>
                      <input
                        id="daily-rate-input"
                        type="number"
                        min={DAILY_RATE_MIN}
                        max={DAILY_RATE_MAX}
                        step={1}
                        value={draftSalary.daily_rate ?? 0}
                        onChange={(e) =>
                          setDraftSalary((prev) => ({
                            ...prev,
                            daily_rate: Number(e.target.value),
                          }))
                        }
                        required
                        className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-mono font-normal"
                      />
                    </label>
                  ) : (
                    <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                      <span>Rate Gaji Pokok (Rp / Jam)</span>
                      <input
                        id="rate-per-hour-input"
                        type="number"
                        min={0}
                        step={1}
                        value={draftSalary.rate_per_hour}
                        onChange={(e) =>
                          setDraftSalary((prev) => ({
                            ...prev,
                            rate_per_hour: Number(e.target.value),
                          }))
                        }
                        required
                        className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-mono font-normal"
                      />
                    </label>
                  )}
                </div>
                <div className="min-w-0">
                  <label
                    htmlFor="salary-ptkp-select"
                    className="block text-xs font-semibold text-slate-400 uppercase mb-1"
                  >
                    <span>Status PTKP (Pajak)</span>
                    <PilihCari
                      id="salary-ptkp-select"
                      value={draftSalary.ptkp_status}
                      onChange={(e) =>
                        setDraftSalary((prev) => ({
                          ...prev,
                          ptkp_status: e.target.value,
                        }))
                      }
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                    >
                      <option value="TK/0">TK/0 (Lajang 0 Tanggungan)</option>
                      <option value="TK/1">TK/1 (Lajang 1 Tanggungan)</option>
                      <option value="TK/2">TK/2 (Lajang 2 Tanggungan)</option>
                      <option value="TK/3">TK/3 (Lajang 3 Tanggungan)</option>
                      <option value="K/0">K/0 (Kawin 0 Tanggungan)</option>
                      <option value="K/1">K/1 (Kawin 1 Tanggungan)</option>
                      <option value="K/2">K/2 (Kawin 2 Tanggungan)</option>
                      <option value="K/3">K/3 (Kawin 3 Tanggungan)</option>
                    </PilihCari>
                  </label>
                </div>
              </div>

              <div>
                <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                  <span>Tanggal Berlaku Efektif</span>
                  <input
                    type="date"
                    value={draftSalary.effective_date}
                    onChange={(e) =>
                      setDraftSalary((prev) => ({
                        ...prev,
                        effective_date: e.target.value,
                      }))
                    }
                    disabled={Boolean(draftSalary.id)}
                    required
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal disabled:opacity-60"
                  />
                </label>
                {draftSalary.id ? (
                  <p className="mt-1 text-xs text-slate-500">
                    Karyawan dan tanggal berlaku dikunci. Untuk tanggal lain,
                    tambahkan rate baru — rate lama tetap tersimpan sebagai
                    riwayat.
                  </p>
                ) : null}
              </div>

              <div className="flex justify-end gap-3 pt-4 border-t border-slate-700">
                <button
                  type="button"
                  onClick={() => setModalSalaryOpen(false)}
                  className="px-4 py-2 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-300 text-sm"
                >
                  Batal
                </button>
                <button
                  type="submit"
                  className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-sm font-semibold"
                >
                  Simpan Rate
                </button>
              </div>
            </form>
          </Modal>
        ) : null}

        {/* Modal Tambah Massal Rate Karyawan */}
        {modalBulkOpen ? (
          <Modal
            title="Tambah Massal Rate Karyawan"
            titleId="modal-bulk-salary-config"
            onClose={() => setModalBulkOpen(false)}
          >
            <form
              onSubmit={handleBulkApply}
              className="space-y-4 text-sm text-slate-300"
            >
              <p className="text-xs text-slate-400">
                Terapkan tarif gaji per jam atau harian tetap secara cepat ke
                banyak karyawan aktif sekaligus. Karyawan yang berbeda (magang,
                direktur, dll.) dapat disunting terpisah setelahnya.
              </p>

              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <label
                  htmlFor="bulk-type-filter-select"
                  className="block text-xs font-semibold text-slate-400 uppercase"
                >
                  <span>Jenis Personil</span>
                  <select
                    id="bulk-type-filter-select"
                    value={bulkDraft.jenis_personil}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        jenis_personil: e.target.value,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="">Semua Jenis</option>
                    {personnelTypes.map((jenis) => (
                      <option key={jenis} value={jenis}>
                        {jenis}
                      </option>
                    ))}
                  </select>
                </label>

                <label
                  htmlFor="bulk-scope-select"
                  className="block text-xs font-semibold text-slate-400 uppercase"
                >
                  <span>Divisi</span>
                  <PilihCari
                    id="bulk-scope-select"
                    value={bulkDraft.divisi}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        divisi: e.target.value,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="">Semua Divisi</option>
                    {divisions.map((divisi) => (
                      <option key={divisi} value={divisi}>
                        {divisi}
                      </option>
                    ))}
                  </PilihCari>
                </label>

                <label
                  htmlFor="bulk-branch-select"
                  className="block text-xs font-semibold text-slate-400 uppercase"
                >
                  <span>Cabang</span>
                  <PilihCari
                    id="bulk-branch-select"
                    value={bulkDraft.id_cabang}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        id_cabang: e.target.value,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="">Semua Cabang</option>
                    {branches.map((cabang) => (
                      <option key={cabang.id_cabang} value={cabang.id_cabang}>
                        {cabang.nama}
                      </option>
                    ))}
                  </PilihCari>
                </label>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <label
                  htmlFor="bulk-salary-type-select"
                  className="block text-xs font-semibold text-slate-400 uppercase"
                >
                  <span>Skema Gaji</span>
                  <select
                    id="bulk-salary-type-select"
                    value={bulkDraft.salary_type}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        salary_type: e.target.value as SalaryType,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="HOURLY">Per Jam + Lembur</option>
                    <option value="FLAT_DAILY">
                      Harian Tetap (tanpa lembur)
                    </option>
                  </select>
                </label>

                {bulkDraft.salary_type === "FLAT_DAILY" ? (
                  <label className="block min-w-0 text-xs font-semibold text-slate-400 uppercase">
                    <span>Tarif Harian (Rp / Hari)</span>
                    <input
                      id="bulk-daily-rate-input"
                      type="number"
                      min={DAILY_RATE_MIN}
                      max={DAILY_RATE_MAX}
                      step={1}
                      value={bulkDraft.daily_rate}
                      onChange={(e) =>
                        setBulkDraft((prev) => ({
                          ...prev,
                          daily_rate: Number(e.target.value),
                        }))
                      }
                      required
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-mono font-normal"
                    />
                  </label>
                ) : (
                  <label className="block min-w-0 text-xs font-semibold text-slate-400 uppercase">
                    <span>Rate Gaji Pokok (Rp / Jam)</span>
                    <input
                      id="bulk-hourly-rate-input"
                      type="number"
                      min={0}
                      step={1}
                      value={bulkDraft.rate_per_hour}
                      onChange={(e) =>
                        setBulkDraft((prev) => ({
                          ...prev,
                          rate_per_hour: Number(e.target.value),
                        }))
                      }
                      required
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-mono font-normal"
                    />
                  </label>
                )}
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <label
                  htmlFor="bulk-ptkp-select"
                  className="block min-w-0 text-xs font-semibold text-slate-400 uppercase"
                >
                  <span>Status PTKP</span>
                  <select
                    id="bulk-ptkp-select"
                    value={bulkDraft.ptkp_status}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        ptkp_status: e.target.value,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="">
                      Pertahankan PTKP terakhir (bawaan TK/0)
                    </option>
                    {PTKP_STATUSES.map((status) => (
                      <option key={status} value={status}>
                        {status}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="block min-w-0 text-xs font-semibold text-slate-400 uppercase">
                  <span>Tanggal Berlaku</span>
                  <input
                    id="bulk-effective-date-input"
                    type="date"
                    value={bulkDraft.effective_date}
                    onChange={(e) =>
                      setBulkDraft((prev) => ({
                        ...prev,
                        effective_date: e.target.value,
                      }))
                    }
                    required
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  />
                </label>
              </div>

              <label
                htmlFor="bulk-only-missing-checkbox"
                className="flex items-start gap-2.5 rounded-lg border border-slate-800 bg-slate-950/50 p-3 text-xs text-slate-300"
              >
                <input
                  id="bulk-only-missing-checkbox"
                  type="checkbox"
                  checked={bulkDraft.only_missing}
                  onChange={(e) =>
                    setBulkDraft((prev) => ({
                      ...prev,
                      only_missing: e.target.checked,
                    }))
                  }
                  className="mt-0.5"
                />
                <span>
                  <strong className="text-slate-100">
                    Hanya karyawan yang belum punya rate
                  </strong>{" "}
                  — nonaktifkan bila ingin menimpa rate karyawan yang sudah
                  diatur sebelumnya.
                </span>
              </label>

              <p className="text-xs font-semibold text-amber-200">
                {bulkTargetCount} dari {bulkMatchedEmployees.length} karyawan
                aktif akan diterapkan
                {bulkSkippedPreview > 0
                  ? ` (${bulkSkippedPreview} sudah punya rate, dilewati)`
                  : ""}
                .
              </p>

              <div className="flex justify-end gap-3 pt-4 border-t border-slate-700">
                <button
                  type="button"
                  onClick={() => setModalBulkOpen(false)}
                  className="px-4 py-2 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-300 text-sm"
                >
                  Batal
                </button>
                <button
                  id="bulk-salary-submit"
                  type="submit"
                  disabled={
                    isSubmittingBulk || bulkMatchedEmployees.length === 0
                  }
                  className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-on-accent text-sm font-semibold disabled:opacity-50"
                >
                  {isSubmittingBulk ? "Menerapkan..." : "Terapkan Massal"}
                </button>
              </div>
            </form>
          </Modal>
        ) : null}

        {/* Modal Form Component */}
        {modalCompOpen ? (
          <Modal
            title="Pengaturan Komponen Payroll"
            titleId="modal-component-config"
            onClose={() => setModalCompOpen(false)}
          >
            <form
              onSubmit={handleSaveComponent}
              className="space-y-4 text-sm text-slate-300"
            >
              <div>
                <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                  <span>Nama Komponen</span>
                  <input
                    type="text"
                    placeholder="Misal: Tunjangan Jabatan, Iuran Koperasi..."
                    value={draftComp.name}
                    onChange={(e) =>
                      setDraftComp((prev) => ({
                        ...prev,
                        name: e.target.value,
                      }))
                    }
                    required
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  />
                </label>
              </div>

              <div className="grid grid-cols-2 gap-4">
                <div>
                  <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                    <span>Kategori</span>
                    <select
                      value={draftComp.category}
                      onChange={(e) =>
                        setDraftComp((prev) => ({
                          ...prev,
                          category: e.target.value as "ALLOWANCE" | "DEDUCTION",
                        }))
                      }
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                    >
                      <option value="ALLOWANCE">
                        Tunjangan (Penambah Gaji)
                      </option>
                      <option value="DEDUCTION">
                        Potongan (Pengurang Gaji)
                      </option>
                    </select>
                  </label>
                </div>
                <div>
                  <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                    <span>Tipe Kalkulasi</span>
                    <select
                      value={draftComp.calc_type}
                      onChange={(e) =>
                        setDraftComp((prev) => ({
                          ...prev,
                          calc_type: e.target.value as "FIXED" | "PERCENTAGE",
                          basis_persen:
                            e.target.value === "PERCENTAGE"
                              ? (prev.basis_persen ?? "BASIC")
                              : "BASIC",
                        }))
                      }
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                    >
                      <option value="FIXED">Nominal Tetap (Rp)</option>
                      <option value="PERCENTAGE">Persentase (%)</option>
                    </select>
                  </label>
                </div>
              </div>

              {draftComp.calc_type === "PERCENTAGE" ? (
                <div>
                  <label
                    htmlFor="component-basis-persen-select"
                    className="block text-xs font-semibold text-slate-400 uppercase mb-1"
                  >
                    <span>Dasar Hitung Persentase</span>
                    <select
                      id="component-basis-persen-select"
                      value={draftComp.basis_persen ?? "BASIC"}
                      onChange={(e) =>
                        setDraftComp((prev) => ({
                          ...prev,
                          basis_persen: e.target.value as BasisPersen,
                        }))
                      }
                      className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                    >
                      <option value="BASIC">Gaji Pokok (hari kerja)</option>
                      <option value="GROSS">
                        Total Bruto (gaji pokok + lembur/hari libur + tunjangan)
                      </option>
                    </select>
                  </label>
                  <p className="mt-1 text-xs text-slate-500">
                    Pilih <strong>Total Bruto</strong> agar potongan/tunjangan
                    persentase tetap terhitung saat karyawan hanya memiliki upah
                    kerja hari libur atau lembur.
                  </p>
                </div>
              ) : null}

              <div>
                <label className="block text-xs font-semibold text-slate-400 uppercase mb-1">
                  <span>Nilai Nominal / Persentase</span>
                  <input
                    type="number"
                    min={0}
                    step="any"
                    value={draftComp.default_value}
                    onChange={(e) =>
                      setDraftComp((prev) => ({
                        ...prev,
                        default_value: Number(e.target.value),
                      }))
                    }
                    required
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-mono font-normal"
                  />
                </label>
              </div>

              <div>
                <label
                  htmlFor="component-applies-to-select"
                  className="block text-xs font-semibold text-slate-400 uppercase mb-1"
                >
                  <span>Penerima</span>
                  <PilihCari
                    id="component-applies-to-select"
                    value={draftComp.applies_to ?? "ALL"}
                    onChange={(e) =>
                      setDraftComp((prev) => ({
                        ...prev,
                        applies_to: e.target.value,
                      }))
                    }
                    className="w-full mt-1 px-3 py-2 bg-slate-800 border border-slate-700 rounded-lg text-slate-200 focus:outline-none focus:border-sky-500 font-normal"
                  >
                    <option value="ALL">Semua karyawan (skema per jam)</option>
                    {employees.map((emp) => (
                      <option
                        key={String(emp.id_unik)}
                        value={String(emp.id_unik)}
                      >
                        {String(emp.nama)} ({String(emp.id_unik)})
                      </option>
                    ))}
                  </PilihCari>
                </label>
                <p className="mt-1 text-xs text-slate-500">
                  Komponen &quot;Semua karyawan&quot; tidak berlaku untuk skema
                  harian tetap. Kasbon atau uang makan pekerja harian dibuat per
                  karyawan.
                </p>
              </div>

              {draftComp.category === "ALLOWANCE" ? (
                <div>
                  <label
                    htmlFor="component-dasar-bpjs"
                    className="flex items-start gap-2 text-sm text-slate-300"
                  >
                    <input
                      id="component-dasar-bpjs"
                      type="checkbox"
                      checked={draftComp.dasar_bpjs === 1}
                      onChange={(e) =>
                        setDraftComp((prev) => ({
                          ...prev,
                          dasar_bpjs: e.target.checked ? 1 : 0,
                        }))
                      }
                      className="mt-0.5"
                    />
                    <span>Tunjangan tetap (dasar BPJS)</span>
                  </label>
                  <p className="mt-1 text-xs text-slate-500">
                    BPJS dihitung dari gaji pokok ditambah tunjangan yang
                    dicentang. Lembur dan tunjangan tidak tetap tidak ikut.
                  </p>
                </div>
              ) : null}

              <div className="flex justify-end gap-3 pt-4 border-t border-slate-700">
                <button
                  type="button"
                  onClick={() => setModalCompOpen(false)}
                  className="px-4 py-2 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-300 text-sm"
                >
                  Batal
                </button>
                <button
                  type="submit"
                  className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-sm font-semibold"
                >
                  Simpan Komponen
                </button>
              </div>
            </form>
          </Modal>
        ) : null}
      </div>
    </AppShell>
  );
}
