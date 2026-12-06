import { rmSync } from "node:fs";
import { build } from "esbuild";

// 先清空：删掉的入口（比如旧的 webview）留下的文件不能被打进 .vsix。
rmSync("dist", { recursive: true, force: true });

await Promise.all([
  build({
    entryPoints: ["src/extension.ts"],
    outfile: "dist/extension.js",
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "node20",
    external: ["vscode"],
    sourcemap: true,
  }),
]);
