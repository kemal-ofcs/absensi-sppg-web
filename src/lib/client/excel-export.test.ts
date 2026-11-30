import { describe, expect, test } from "bun:test";
import {
  AngkaExcel,
  buildXlsxBuffer,
  buildXlsxWorkbook,
  netralkanFormula,
} from "./excel-export";
import { readWorkbookTable } from "./xlsx";

// T-44: sel CSV dari data pengguna tidak boleh dijalankan Excel sebagai formula.
describe("netralkanFormula", () => {
  const kasus: Array<[string, string]> = [
    ['=HYPERLINK("http://x","klik")', `'=HYPERLINK("http://x","klik")`],
    ["@SUM(A1)", "'@SUM(A1)"],
    ["+cmd|' /C calc'!A0", "'+cmd|' /C calc'!A0"],
    ["-1+1", "'-1+1"],
    ["\tisi", "'\tisi"],
    ["\risi", "'\risi"],
    ["Budi Santoso", "Budi Santoso"],
    ["-", "-"],
    ["-5", "-5"],
    ["+62812", "+62812"],
    ["-2,5", "-2,5"],
    ["", ""],
  ];
  for (const [masuk, keluar] of kasus) {
    test(JSON.stringify(masuk), () => {
      expect(netralkanFormula(masuk)).toBe(keluar);
    });
  }
});

describe("buildXlsxBuffer", () => {
  test("AngkaExcel terbaca kembali sebagai sel Angka; nilai lain tetap teks", async () => {
    const bytes = buildXlsxBuffer(
      "Uji",
      ["Kode", "Saldo", "NIK"],
      [["BRG-1", new AngkaExcel(10.25), "0012"]],
    );
    const { rows, selAngka } = await readWorkbookTable(
      new File([bytes as unknown as BlobPart], "uji.xlsx"),
    );
    expect(rows[1]).toEqual(["BRG-1", "10.25", "0012"]);
    expect(selAngka[1]).toEqual([false, true, false]);
  });
});

describe("buildXlsxWorkbook", () => {
  test("beberapa sheet: sheet pertama terbaca, pane beku dan lebar tertulis", async () => {
    const bytes = buildXlsxWorkbook([
      {
        nama: "Rekap",
        headers: ["No", "Nama", "1 Sen"],
        rows: [[new AngkaExcel(1), "Ani", "H"]],
        lebar: [5, 30, 7],
        kolomBeku: 2,
      },
      { nama: "Detail", headers: ["Tanggal"], rows: [["2026-10-05"]] },
    ]);
    const { rows } = await readWorkbookTable(
      new File([bytes as unknown as BlobPart], "uji.xlsx"),
    );
    expect(rows).toEqual([
      ["No", "Nama", "1 Sen"],
      ["1", "Ani", "H"],
    ]);
    const xml = new TextDecoder().decode(bytes);
    expect(xml).toContain('<sheet name="Detail" sheetId="2" r:id="rId2"/>');
    expect(xml).toContain('<pane xSplit="2" ySplit="1" topLeftCell="C2"');
    expect(xml).toContain('<col min="2" max="2" width="30" customWidth="1"/>');
  });

  test("tanpaJudul: data mulai di baris 1", async () => {
    const bytes = buildXlsxWorkbook([
      {
        nama: "Bank",
        headers: ["Rek", "Nominal"],
        rows: [["0012", new AngkaExcel(5)]],
        tanpaJudul: true,
      },
    ]);
    const { rows } = await readWorkbookTable(
      new File([bytes as unknown as BlobPart], "uji.xlsx"),
    );
    expect(rows).toEqual([["0012", "5"]]);
  });
});
