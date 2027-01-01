/**
 * Offline Ed25519 Team license signer & canonical JSON encoder.
 *
 * Byte-for-byte compatible with:
 * - Rust `rust/crates/anchorcore/src/license.rs` (`py_canonical` + `verify_license`)
 * - Python `scripts/make_license.py` (`json.dumps(payload, sort_keys=True, separators=(",", ":"))`)
 *
 * Invariant: every value in `payload` MUST be a JSON string (e.g. `"trial": "true"`).
 */

const PKCS8_ED25519_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06,
  0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

export interface LicenseDocument {
  payload: Record<string, string>;
  signature: string;
}

export interface SignedLicense {
  document: LicenseDocument;
  json: string;
  keyId: string;
  issued: string;
  maintenanceUntil: string;
}

/**
 * Python `json.dumps(s, ensure_ascii=True)` string escaping.
 * Because JS strings are UTF-16 code units, iterating by `charCodeAt` emits
 * `\uXXXX` for BMP non-ASCII and `\ud8XX\udcXX` surrogate pairs above U+FFFF,
 * matching Python and Rust `license.rs::py_json_string` byte-for-byte.
 */
export function pyJsonString(s: string): string {
  let out = '"';
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i);
    if (code === 0x22) out += '\\"';
    else if (code === 0x5c) out += "\\\\";
    else if (code === 0x08) out += "\\b";
    else if (code === 0x09) out += "\\t";
    else if (code === 0x0a) out += "\\n";
    else if (code === 0x0c) out += "\\f";
    else if (code === 0x0d) out += "\\r";
    else if (code < 0x20 || code > 0x7e) {
      out += `\\u${code.toString(16).padStart(4, "0")}`;
    } else {
      out += s[i];
    }
  }
  out += '"';
  return out;
}

/**
 * Canonical JSON of a flat string map matching Python
 * `json.dumps(payload, sort_keys=True, separators=(",", ":"))`.
 */
export function pyCanonical(payload: Record<string, string>): string {
  const keys = Object.keys(payload).sort();
  let out = "{";
  for (let i = 0; i < keys.length; i++) {
    if (i > 0) out += ",";
    const k = keys[i];
    const v = payload[k];
    if (typeof v !== "string") {
      throw new Error(`License payload field "${k}" must be a string`);
    }
    out += `${pyJsonString(k)}:${pyJsonString(v)}`;
  }
  out += "}";
  return out;
}

export function hexToBytes(hex: string): Uint8Array {
  const clean = hex.trim();
  if (clean.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(clean)) {
    throw new Error("Invalid hex string");
  }
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (const b of bytes) {
    out += b.toString(16).padStart(2, "0");
  }
  return out;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  for (const b of bytes) {
    bin += String.fromCharCode(b);
  }
  return btoa(bin);
}

export function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

function base64UrlToBytes(b64url: string): Uint8Array {
  const padded = b64url.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (b64url.length % 4)) % 4);
  return base64ToBytes(padded);
}

async function importEd25519PrivateKey(privateKeyHex: string): Promise<{ key: CryptoKey; publicKeyHex: string }> {
  const seed = hexToBytes(privateKeyHex);
  if (seed.length !== 32) {
    throw new Error(`Ed25519 private key must be 32 bytes (64 hex chars), got ${seed.length} bytes`);
  }
  const pkcs8 = new Uint8Array(PKCS8_ED25519_PREFIX.length + 32);
  pkcs8.set(PKCS8_ED25519_PREFIX, 0);
  pkcs8.set(seed, PKCS8_ED25519_PREFIX.length);

  const key = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, true, ["sign"]);
  const jwk = await crypto.subtle.exportKey("jwk", key);
  if (!jwk.x) {
    throw new Error("Could not derive Ed25519 public key from private seed");
  }
  const publicKeyHex = bytesToHex(base64UrlToBytes(jwk.x));
  return { key, publicKeyHex };
}

export function isoDateUtc(date: Date): string {
  return date.toISOString().slice(0, 10);
}

export function addDaysIso(baseDate: Date, days: number): string {
  const next = new Date(Date.UTC(baseDate.getUTCFullYear(), baseDate.getUTCMonth(), baseDate.getUTCDate() + days));
  return isoDateUtc(next);
}

export function unixSecondsToIsoDate(tsSeconds: number): string {
  return isoDateUtc(new Date(tsSeconds * 1000));
}

export async function signTeamLicense(opts: {
  privateKeyHex: string;
  org: string;
  issued?: string;
  maintenanceUntil: string;
  trial?: boolean;
}): Promise<SignedLicense> {
  const org = opts.org.trim();
  if (!org) {
    throw new Error("Organization name is required");
  }
  const issued = opts.issued ?? isoDateUtc(new Date());
  const { key, publicKeyHex } = await importEd25519PrivateKey(opts.privateKeyHex);
  const keyId = publicKeyHex.slice(0, 8);

  const payload: Record<string, string> = {
    org,
    edition: "team",
    issued,
    maintenance_until: opts.maintenanceUntil,
    key_id: keyId,
  };
  if (opts.trial) {
    payload.trial = "true";
  }

  const canonical = pyCanonical(payload);
  const sigBuf = await crypto.subtle.sign("Ed25519", key, new TextEncoder().encode(canonical));
  const signature = bytesToBase64(new Uint8Array(sigBuf));
  const document: LicenseDocument = { payload, signature };
  return {
    document,
    json: JSON.stringify(document, null, 2),
    keyId,
    issued,
    maintenanceUntil: opts.maintenanceUntil,
  };
}

/** Verify an AnchorCore license JSON document against a 32-byte hex Ed25519 public key. */
export async function verifyTeamLicense(rawJson: string, publicKeyHex: string): Promise<boolean> {
  const parsed = JSON.parse(rawJson) as Partial<LicenseDocument>;
  if (!parsed || typeof parsed !== "object" || !parsed.payload || typeof parsed.signature !== "string") {
    return false;
  }
  if (parsed.payload.edition !== "team") {
    return false;
  }
  const pubBytes = hexToBytes(publicKeyHex);
  if (pubBytes.length !== 32) {
    return false;
  }
  const pubKey = await crypto.subtle.importKey("raw", pubBytes, { name: "Ed25519" }, false, ["verify"]);
  const canonical = pyCanonical(parsed.payload);
  const sigBytes = base64ToBytes(parsed.signature);
  return crypto.subtle.verify("Ed25519", pubKey, sigBytes, new TextEncoder().encode(canonical));
}
