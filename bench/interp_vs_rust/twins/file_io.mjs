import fs from "node:fs";
import os from "node:os";
import path from "node:path";
const p = path.join(os.tmpdir(), "wj_ivr_file_io_node.txt");
let body = "";
for (let i = 0; i < 100000; i++) body += `${i},${(i * 3) % 1000}\n`;
fs.writeFileSync(p, body);
const text = fs.readFileSync(p, "utf8");
let total = 0, lines = 0;
for (const line of text.split("\n")) {
  if (line.length === 0) continue;
  total += parseInt(line.split(",")[1], 10);
  lines++;
}
fs.unlinkSync(p);
console.log(`${lines} ${total}`);
