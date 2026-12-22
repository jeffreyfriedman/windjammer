const parts = [];
for (let i = 0; i < 20000; i++) parts.push(`{"id":${i},"name":"item${i}","tags":[${i % 5},${i % 7}]}`);
const doc = JSON.parse("[" + parts.join(",") + "]");
let total = 0;
for (const it of doc) total += it.id;
console.log(`${doc.length} ${total} ${JSON.stringify(doc).length}`);
