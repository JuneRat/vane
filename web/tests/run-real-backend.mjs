import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

if (!process.env.VANE_TEST_DATABASE_URL) {
  console.error("test:e2e requires VANE_TEST_DATABASE_URL pointing to PostgreSQL 18 with CREATEDB; see docs/browser-e2e.md.");
  process.exitCode = 1;
} else {
  const child = spawn("cargo", ["test", "-p", "vane-server", "--test", "browser_e2e", "--", "--ignored", "--nocapture"], {
    cwd: fileURLToPath(new URL("../../", import.meta.url)),
    stdio: "inherit",
    env: { ...process.env, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || "2" },
  });
  child.on("error", () => {
    console.error("test:e2e requires Cargo on PATH.");
    process.exitCode = 1;
  });
  child.on("exit", (code) => { process.exitCode = code ?? 1; });
}
