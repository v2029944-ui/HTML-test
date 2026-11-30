import fs from "node:fs";

const token = process.env.FIGMA_TOKEN;
const fileKey = process.env.FILE_KEY;
const pageFilter = (process.env.PAGE_FILTER || "").trim().toLowerCase();
const scale = process.env.SCALE || "2";

if (!token || !fileKey) {
  throw new Error("Missing FIGMA_TOKEN or FILE_KEY");
}

const raw = JSON.parse(fs.readFileSync(process.env.FIGMA_FILE, "utf8"));

const slug = (s) =>
  s.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 80) || "frame";

const frames = [];

function collect(page, node) {
  if (node.type === "SECTION") {
    for (const child of node.children || []) collect(page, child);
    return;
  }
  if (node.type === "FRAME") {
    frames.push({ page: page.name, node });
  }
}

for (const page of raw.document.children || []) {
  if (pageFilter && !page.name.toLowerCase().includes(pageFilter)) continue;
  for (const node of page.children || []) collect(page, node);
}

fs.mkdirSync("design/figma/screens", { recursive: true });
fs.mkdirSync("design/screens", { recursive: true });

const manifest = [];
const used = new Set();

for (const { page, node } of frames) {
  let name = slug(`${page}-${node.name}`);
  let base = name;
  let i = 2;
  while (used.has(name)) name = `${base}-${i++}`;
  used.add(name);

  fs.writeFileSync(
    `design/figma/screens/${name}.json`,
    JSON.stringify(node, null, 2)
  );

  manifest.push({
    id: node.id,
    name: node.name,
    page,
    slug: name,
    json: `design/figma/screens/${name}.json`,
    image: `design/screens/${name}.png`,
    width: node.absoluteBoundingBox?.width,
    height: node.absoluteBoundingBox?.height,
  });
}

fs.writeFileSync(
  "design/index.json",
  JSON.stringify(
    { file: raw.name, lastModified: raw.lastModified, styles: raw.styles || {}, screens: manifest },
    null,
    2
  )
);

const BATCH = 30;
for (let i = 0; i < manifest.length; i += BATCH) {
  const batch = manifest.slice(i, i + BATCH);
  const ids = batch.map((m) => m.id).join(",");
  const res = await fetch(
    `https://api.figma.com/v1/images/${fileKey}?ids=${ids}&format=png&scale=${scale}`,
    { headers: { "X-Figma-Token": token } }
  );
  if (!res.ok) throw new Error(`Figma images ${res.status}: ${await res.text()}`);
  const data = await res.json();

  for (const m of batch) {
    const url = data.images?.[m.id];
    if (!url) continue;
    const img = await fetch(url);
    if (!img.ok) continue;
    fs.writeFileSync(m.image, Buffer.from(await img.arrayBuffer()));
  }
}

console.log(`Exported ${manifest.length} frames`);
