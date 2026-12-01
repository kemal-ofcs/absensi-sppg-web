import { formatTanggalOperasional } from "@/lib/attendance/time-policy";

export type DateRangePreset =
  | "today"
  | "last7Days"
  | "thisWeek"
  | "thisMonth"
  | "lastMonth"
  | "last30Days";

export interface IsoDateRange {
  start: string;
  end: string;
}

export function getOperationalToday(now: Date | number = Date.now()): string {
  return formatTanggalOperasional(now);
}

export function shiftIsoDate(isoDate: string, offsetDays: number): string {
  const date = new Date(`${isoDate}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + offsetDays);
  return date.toISOString().slice(0, 10);
}

export function getMonthRange(todayStr: string, monthOffset = 0): IsoDateRange {
  const first = new Date(`${todayStr.slice(0, 7)}-01T00:00:00Z`);
  first.setUTCMonth(first.getUTCMonth() + monthOffset);
  const year = first.getUTCFullYear();
  const month = first.getUTCMonth() + 1;
  const last = new Date(Date.UTC(year, month, 0));
  return {
    start: first.toISOString().slice(0, 10),
    end: last.toISOString().slice(0, 10),
  };
}

export function getDateRangeForPreset(
  preset: DateRangePreset,
  todayStr: string,
): IsoDateRange {
  if (preset === "today") {
    return { start: todayStr, end: todayStr };
  }
  if (preset === "last7Days") {
    return { start: shiftIsoDate(todayStr, -6), end: todayStr };
  }
  if (preset === "thisWeek") {
    const day = new Date(`${todayStr}T00:00:00Z`).getUTCDay();
    return {
      start: shiftIsoDate(todayStr, day === 0 ? -6 : 1 - day),
      end: todayStr,
    };
  }
  if (preset === "thisMonth") {
    return getMonthRange(todayStr, 0);
  }
  if (preset === "lastMonth") {
    return getMonthRange(todayStr, -1);
  }
  return { start: shiftIsoDate(todayStr, -29), end: todayStr };
}

export function resolveActiveDatePreset<T extends DateRangePreset>(
  presets: readonly T[],
  start: string,
  end: string,
  todayStr: string,
): T | null {
  for (const preset of presets) {
    const range = getDateRangeForPreset(preset, todayStr);
    if (start === range.start && end === range.end) {
      return preset;
    }
  }
  return null;
}
