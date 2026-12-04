// esbuild 把 webview 里 import 的 .css 打成 dist/webview.css；类型检查只需知道它存在。
declare module "*.css";
