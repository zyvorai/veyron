// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../api.js";
import { VmLogs, cleanConsole, filterLines } from "../VmLogs.jsx";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("cleanConsole", () => {
  it("drops colour and title sequences and keeps the words", () => {
    const esc = String.fromCharCode(27);
    const bel = String.fromCharCode(7);
    expect(cleanConsole(`[ ${esc}[0;32mOK${esc}[0m ] up\r\n${esc}]0;title${bel}login:`)).toBe("[ OK ] up\nlogin:");
  });
  it("keeps tabs and takes nothing as empty", () => {
    expect(cleanConsole("a\tb")).toBe("a\tb");
    expect(cleanConsole(undefined)).toBe("");
  });
});

describe("filterLines", () => {
  it("keeps matching lines whatever their case", () => {
    expect(filterLines("boot\ncloud-init: FAILED\ndone", "failed")).toBe("cloud-init: FAILED");
    expect(filterLines("boot\ndone", " ")).toBe("boot\ndone");
    expect(filterLines("boot", "zzz")).toContain("No line contains");
  });
});

describe("Logs tab", () => {
  let root;
  let host;
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    vi.restoreAllMocks();
  });
  const mount = async () => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    await act(async () => root.render(createElement(VmLogs, { row: { name: "web", ns: "prod" } })));
  };

  it("reads the last 500 lines and reads again on Refresh", async () => {
    const read = vi.spyOn(api, "vmLogs").mockResolvedValue("cloud-init done");
    await mount();
    expect(read).toHaveBeenCalledWith("prod", "web", 500);
    expect(host.textContent).toContain("cloud-init done");
    await act(async () => [...host.querySelectorAll("button")].find((b) => b.textContent === "Refresh").click());
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("says why it could not read, and offers nothing to download", async () => {
    vi.spyOn(api, "vmLogs").mockRejectedValue(new Error("runtime logs: no relay"));
    await mount();
    expect(host.textContent).toContain("Could not read the console log: runtime logs: no relay");
    expect([...host.querySelectorAll("button")].find((b) => b.textContent === "Download").disabled).toBe(true);
  });
});
