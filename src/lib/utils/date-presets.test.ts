import { describe, expect, test } from "bun:test";
import {
  getDateRangeForPreset,
  getOperationalToday,
  resolveActiveDatePreset,
  shiftIsoDate,
} from "./date-presets";

const ATTENDANCE_PRESETS = ["today", "last7Days", "thisMonth"] as const;
const MONTH_PRESETS = ["thisMonth", "lastMonth"] as const;

describe("date-presets", () => {
  test("tanggal 1 awal bulan memisahkan preset Hari Ini dan Bulan Ini", () => {
    const todayStr = "2026-12-01";

    const todayRange = getDateRangeForPreset("today", todayStr);
    expect(todayRange).toEqual({ start: "2026-12-01", end: "2026-12-01" });
    expect(
      resolveActiveDatePreset(
        ATTENDANCE_PRESETS,
        todayRange.start,
        todayRange.end,
        todayStr,
      ),
    ).toBe("today");

    const monthRange = getDateRangeForPreset("thisMonth", todayStr);
    expect(monthRange).toEqual({ start: "2026-12-01", end: "2026-12-31" });
    expect(
      resolveActiveDatePreset(
        ATTENDANCE_PRESETS,
        monthRange.start,
        monthRange.end,
        todayStr,
      ),
    ).toBe("thisMonth");
  });

  test("tanggal 7 tidak menabrakkan 7 Hari Terakhir dengan Bulan Ini", () => {
    const todayStr = "2026-12-07";

    const last7Range = getDateRangeForPreset("last7Days", todayStr);
    expect(last7Range).toEqual({ start: "2026-12-01", end: "2026-12-07" });
    expect(
      resolveActiveDatePreset(
        ATTENDANCE_PRESETS,
        last7Range.start,
        last7Range.end,
        todayStr,
      ),
    ).toBe("last7Days");

    const monthRange = getDateRangeForPreset("thisMonth", todayStr);
    expect(monthRange).toEqual({ start: "2026-12-01", end: "2026-12-31" });
    expect(
      resolveActiveDatePreset(
        ATTENDANCE_PRESETS,
        monthRange.start,
        monthRange.end,
        todayStr,
      ),
    ).toBe("thisMonth");
  });

  test("preset payroll: Minggu Ini, Bulan Ini, Bulan Lalu, dan 30 Hari Terakhir (30 hari inklusif)", () => {
    // 2026-12-03 = Kamis
    expect(getDateRangeForPreset("thisWeek", "2026-12-03")).toEqual({
      start: "2026-11-30",
      end: "2026-12-03",
    });
    // 2026-12-06 = Minggu
    expect(getDateRangeForPreset("thisWeek", "2026-12-06")).toEqual({
      start: "2026-11-30",
      end: "2026-12-06",
    });
    expect(getDateRangeForPreset("lastMonth", "2026-01-15")).toEqual({
      start: "2025-12-01",
      end: "2025-12-31",
    });
    expect(getDateRangeForPreset("lastMonth", "2026-03-10")).toEqual({
      start: "2026-02-01",
      end: "2026-02-28",
    });
    expect(getDateRangeForPreset("lastMonth", "2028-03-10")).toEqual({
      start: "2028-02-01",
      end: "2028-02-29",
    });
    // 30 hari inklusif: 2026-12-02 s/d 2026-12-31 = 30 hari
    expect(getDateRangeForPreset("last30Days", "2026-12-31")).toEqual({
      start: "2026-12-02",
      end: "2026-12-31",
    });
  });

  test("resolveActiveDatePreset membedakan Bulan Ini, Bulan Lalu, dan rentang manual", () => {
    const todayStr = "2026-12-01";
    expect(
      resolveActiveDatePreset(
        MONTH_PRESETS,
        "2026-12-01",
        "2026-12-31",
        todayStr,
      ),
    ).toBe("thisMonth");
    expect(
      resolveActiveDatePreset(
        MONTH_PRESETS,
        "2026-11-01",
        "2026-11-30",
        todayStr,
      ),
    ).toBe("lastMonth");
    expect(
      resolveActiveDatePreset(
        ATTENDANCE_PRESETS,
        "2026-12-05",
        "2026-12-10",
        todayStr,
      ),
    ).toBeNull();
  });

  test("menghitung akhir bulan (28, 29 kabisat, 30) dan pergantian tahun", () => {
    expect(getDateRangeForPreset("thisMonth", "2026-02-01")).toEqual({
      start: "2026-02-01",
      end: "2026-02-28",
    });
    expect(getDateRangeForPreset("thisMonth", "2028-02-01")).toEqual({
      start: "2028-02-01",
      end: "2028-02-29",
    });
    expect(getDateRangeForPreset("thisMonth", "2026-04-15")).toEqual({
      start: "2026-04-01",
      end: "2026-04-30",
    });
    expect(shiftIsoDate("2026-01-01", -6)).toBe("2025-12-26");
  });

  test("tanggal operasional memakai zona WIB (Asia/Jakarta), bukan UTC", () => {
    // 17:30 UTC = 00:30 WIB hari berikutnya
    const earlyMorningWib = Date.parse("2026-11-30T17:30:00Z");
    expect(getOperationalToday(earlyMorningWib)).toBe("2026-12-01");
  });
});
