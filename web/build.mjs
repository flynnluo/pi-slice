import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const MAX_APP_BUNDLE_BYTES = 1024 * 1024;
const MAX_INLINE_BUNDLE_BYTES = 512 * 1024;
const CSS_PLACEHOLDER = "/*__PI_SLICE_CSS__*/";
const JS_PLACEHOLDER = "/*__PI_SLICE_JS__*/";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

const templateFile = path.resolve(__dirname, "index.html");
const distDir = path.resolve(__dirname, "..", "dist");

const TARGETS = [
  {
    name: "dist/app.html",
    entryFile: path.resolve(__dirname, "src", "app.tsx"),
    outFile: path.resolve(distDir, "app.html"),
    maxBytes: MAX_APP_BUNDLE_BYTES,
  },
  {
    name: "dist/inline.html",
    entryFile: path.resolve(__dirname, "src", "inline.tsx"),
    outFile: path.resolve(distDir, "inline.html"),
    maxBytes: MAX_INLINE_BUNDLE_BYTES,
  },
];

function escapeInlineStyle(css) {
  return css.replace(/<\/style/gi, "<\\/style");
}

function escapeInlineScript(js) {
  return js.replace(/<\/script/gi, "<\\/script");
}

const zodEnglishOnlyPlugin = {
  name: "zod-english-only-locales",
  setup(pluginBuild) {
    pluginBuild.onLoad({ filter: /zod[\\/]v4[\\/]locales[\\/]index\.js$/ }, () => ({
      contents: 'export { default as en } from "./en.js";\n',
      loader: "js",
    }));
  },
};

async function buildTarget(template, target) {
  if (!fs.existsSync(target.entryFile)) {
    throw new Error(`Entry file not found: ${target.entryFile}`);
  }

  const result = await esbuild.build({
    entryPoints: [target.entryFile],
    bundle: true,
    minify: true,
    treeShaking: true,
    format: "esm",
    target: ["es2022"],
    jsx: "automatic",
    jsxImportSource: "preact",
    legalComments: "none",
    write: false,
    outdir: distDir,
    entryNames: "bundle",
    loader: {
      ".svg": "dataurl",
    },
    define: {
      "process.env.NODE_ENV": '"production"',
    },
    plugins: [zodEnglishOnlyPlugin],
    metafile: true,
  });

  let jsBundle = "";
  let cssBundle = "";

  for (const file of result.outputFiles) {
    if (file.path.endsWith(".js")) {
      jsBundle += (jsBundle ? "\n" : "") + file.text;
    } else if (file.path.endsWith(".css")) {
      cssBundle += (cssBundle ? "\n" : "") + file.text;
    }
  }

  if (!jsBundle) {
    throw new Error(`esbuild produced no JavaScript output for ${target.name}.`);
  }

  const html = template
    .replace(CSS_PLACEHOLDER, () => escapeInlineStyle(cssBundle))
    .replace(JS_PLACEHOLDER, () => escapeInlineScript(jsBundle));

  fs.mkdirSync(distDir, { recursive: true });
  const tmpFile = `${target.outFile}.tmp`;
  fs.writeFileSync(tmpFile, html, "utf8");
  fs.renameSync(tmpFile, target.outFile);

  const jsBytes = Buffer.byteLength(jsBundle, "utf8");
  const cssBytes = Buffer.byteLength(cssBundle, "utf8");
  const totalBytes = Buffer.byteLength(html, "utf8");
  const kib = (totalBytes / 1024).toFixed(1);
  const limitKib = (target.maxBytes / 1024).toFixed(0);

  console.log(
    `[pi-slice] Built ${target.name}: ${totalBytes} bytes (${kib} KiB / ${limitKib} KiB budget) [js=${jsBytes}B, css=${cssBytes}B]`,
  );

  if (totalBytes > target.maxBytes) {
    throw new Error(
      `Bundle size budget exceeded for ${target.name}: ${totalBytes} bytes (${kib} KiB) > ${target.maxBytes} bytes (${limitKib} KiB).`,
    );
  }
}

async function build() {
  if (!fs.existsSync(templateFile)) {
    throw new Error(`HTML template not found: ${templateFile}`);
  }
  const template = fs.readFileSync(templateFile, "utf8");
  if (!template.includes(CSS_PLACEHOLDER) || !template.includes(JS_PLACEHOLDER)) {
    throw new Error("web/index.html is missing required inline bundle placeholders.");
  }

  for (const target of TARGETS) {
    await buildTarget(template, target);
  }
}

build().catch((err) => {
  console.error("[pi-slice] Build failed:", err instanceof Error ? err.message : err);
  process.exit(1);
});
