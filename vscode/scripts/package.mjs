// 打包：版本号读仓库根 Cargo.toml 的 [package] version，不在这里写死。
import { readFileSync, copyFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync } from "node:child_process";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..");
const cargo = readFileSync(join(root, "..", "Cargo.toml"), "utf8");
const pkg = /\[package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(cargo);
if (!pkg) throw new Error("找不到 Cargo.toml 的 [package] version");
const version = pkg[1];

// vsce 要在插件目录里找 LICENSE，用仓库根那份。
if (!existsSync(join(root, "LICENSE"))) copyFileSync(join(root, "..", "LICENSE"), join(root, "LICENSE"));

execFileSync("node", [join(root, "esbuild.mjs")], { cwd: root, stdio: "inherit" });
const vsce = join(root, "node_modules", ".bin", "vsce");
execFileSync(
  vsce,
  ["package", version, "--no-dependencies", "--no-update-package-json", "--allow-missing-repository", "--no-rewrite-relative-links", "--out", `dct-${version}.vsix`],
  { cwd: root, stdio: "inherit" },
);
