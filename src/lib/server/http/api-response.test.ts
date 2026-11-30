import { expect, mock, spyOn, test } from "bun:test";

mock.module("server-only", () => ({}));

test("kegagalan fetch database dilaporkan sebagai layanan sementara", async () => {
  const { toApiErrorResponse } = await import("./api-response");
  const response = toApiErrorResponse(new TypeError("fetch failed"));

  expect(response.status).toBe(503);
  expect(await response.json()).toEqual({
    sukses: false,
    pesan:
      "Database server sedang tidak dapat dijangkau. Periksa koneksi internet lalu coba sinkronkan kembali.",
  });
});

test("galat database mentah tidak diteruskan ke klien", async () => {
  const { toApiErrorResponse } = await import("./api-response");
  // Galat aslinya sengaja dicatat ke log server; di tes ini log itu hanya
  // akan tampil sebagai baris `error:` palsu di keluaran gerbang kualitas.
  const diam = spyOn(console, "error").mockImplementation(() => {});
  const response = toApiErrorResponse(
    new Error("SQLite error: no such table: hr_profil_lama"),
  );
  expect(diam).toHaveBeenCalled();
  diam.mockRestore();

  expect(response.status).toBe(500);
  const body = await response.json();
  expect(body.pesan).not.toContain("hr_profil_lama");
});

test("galat tak terduga tidak membocorkan detail internal (T-46)", async () => {
  const { toApiErrorResponse } = await import("./api-response");
  const diam = spyOn(console, "error").mockImplementation(() => {});
  const sistem = Object.assign(
    new Error("ENOENT: no such file or directory, open '/app/rahasia.json'"),
    { code: "ENOENT" },
  );
  for (const galat of [
    new TypeError("Cannot read properties of undefined (reading 'trim')"),
    new RangeError("Invalid array length"),
    sistem,
  ]) {
    const response = toApiErrorResponse(galat);
    expect(response.status).toBe(500);
    const body = await response.json();
    expect(body.pesan).not.toContain("trim");
    expect(body.pesan).not.toContain("/app/");
  }
  diam.mockRestore();
});
