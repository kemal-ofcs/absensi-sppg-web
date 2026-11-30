import { expect, test } from "bun:test";
import { buangNolDepan } from "./NolDepanAngka";

test("nol di depan dibuang, desimal dan nol tunggal tetap", () => {
  expect(buangNolDepan("0300")).toBe("300");
  expect(buangNolDepan("0003")).toBe("3");
  expect(buangNolDepan("-007")).toBe("-7");
  expect(buangNolDepan("00.5")).toBe("0.5");
  expect(buangNolDepan("0.5")).toBe("0.5");
  expect(buangNolDepan("0")).toBe("0");
  expect(buangNolDepan("300")).toBe("300");
  expect(buangNolDepan("")).toBe("");
});
