import { defineConfig } from "vitest/config";
import { fileURLToPath } from "node:url";

export default defineConfig({
  resolve: {
    alias: {
      // vitest 加载不了真正的 vscode 模块；所有测试都走这个桩。
      vscode: fileURLToPath(new URL("./test/vscode-stub.ts", import.meta.url)),
    },
  },
  test: { globals: true, include: ["test/**/*.test.ts"] },
});
