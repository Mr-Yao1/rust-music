const fs = require('node:fs');
const crypto = require('node:crypto');
const [exe, tag, pub] = process.argv.slice(2);
const key = crypto.createPrivateKey({
  key: Buffer.from(fs.readFileSync(0, "utf8").trim(), "base64"),
  format: "der", type: "pkcs8"
});
const raw = crypto.createPublicKey(key).export({type: "spki", format: "der"}).subarray(-32);
if (!raw.equals(fs.readFileSync(pub))) throw Error("Wrong signing key");
const message = Buffer.concat([Buffer.from("Rust Music windows-x64 " + tag + "\n"), fs.readFileSync(exe)]);
fs.writeFileSync(exe + ".sig", crypto.sign(null, message, key));
