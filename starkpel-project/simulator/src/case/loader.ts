// Downloads the case bundle that the runtime serves (ws-protocol section 1) and turns it into
// geometry. The manifest SHA-256 is compared with hello.case.manifest_sha256 and every blob
// with its manifest entry, so the identity shown to the user is the one actually drawn.

import {
  buildCaseGeometry,
  CaseBundleError,
  parseManifest,
  referencedBlobNames,
  type CaseGeometry,
  type CaseManifest,
} from './bundle.ts';

export type FetchLike = (url: string, init?: { signal?: AbortSignal }) => Promise<{
  ok: boolean;
  status: number;
  arrayBuffer(): Promise<ArrayBuffer>;
}>;

export type Sha256Hex = (bytes: Uint8Array) => Promise<string | null>;

/** SHA-256 with WebCrypto; null where crypto.subtle is unavailable (insecure origin). */
export async function webCryptoSha256Hex(bytes: Uint8Array): Promise<string | null> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return null;
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const digest = await subtle.digest('SHA-256', copy.buffer);
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
}

export interface LoadedCase {
  manifest: CaseManifest;
  geometry: CaseGeometry;
  /** false when the hashes could not be computed (no WebCrypto). */
  hashesChecked: boolean;
  manifestBytes: number;
  blobBytes: number;
}

export interface LoadCaseOptions {
  baseUrl: string;
  expectedManifestSha256: string;
  fetch?: FetchLike;
  sha256?: Sha256Hex;
  signal?: AbortSignal;
}

async function getBytes(f: FetchLike, url: string, signal?: AbortSignal): Promise<Uint8Array | null> {
  const res = await f(url, signal ? { signal } : undefined);
  if (res.status === 404) return null;
  if (!res.ok) throw new CaseBundleError('missing_blob', `GET ${url} answered ${res.status}`);
  return new Uint8Array(await res.arrayBuffer());
}

export async function loadCase(opts: LoadCaseOptions): Promise<LoadedCase> {
  const f = opts.fetch ?? ((url, init) => fetch(url, init));
  const sha = opts.sha256 ?? webCryptoSha256Hex;
  const base = opts.baseUrl.replace(/\/$/, '');
  const manifestBytes = await getBytes(f, `${base}/api/v1/case/manifest`, opts.signal);
  if (!manifestBytes) throw new CaseBundleError('manifest_invalid', 'the runtime has no case loaded (404)');
  const manifestHash = await sha(manifestBytes);
  if (manifestHash !== null && manifestHash !== opts.expectedManifestSha256) {
    throw new CaseBundleError(
      'manifest_hash_mismatch',
      `manifest SHA-256 ${manifestHash} differs from hello.case.manifest_sha256 ${opts.expectedManifestSha256}`,
    );
  }
  const manifest = parseManifest(manifestBytes);
  const blobs = new Map<string, Uint8Array>();
  let blobBytes = 0;
  let hashesChecked = manifestHash !== null;
  for (const name of referencedBlobNames(manifest)) {
    const spec = manifest.blobs[name];
    if (!spec) throw new CaseBundleError('missing_blob', `blob ${name} is not listed in manifest.blobs`);
    const bytes = await getBytes(f, `${base}/api/v1/case/blobs/${encodeURIComponent(name)}`, opts.signal);
    if (!bytes) throw new CaseBundleError('missing_blob', `blob ${name}: 404`);
    if (bytes.byteLength !== spec.byte_length) {
      throw new CaseBundleError('blob_size_mismatch', `blob ${name}: received ${bytes.byteLength} bytes, manifest says ${spec.byte_length}`);
    }
    const h = await sha(bytes);
    if (h === null) hashesChecked = false;
    else if (h !== spec.sha256) throw new CaseBundleError('blob_hash_mismatch', `blob ${name}: SHA-256 differs from the manifest`);
    blobs.set(name, bytes);
    blobBytes += bytes.byteLength;
  }
  const geometry = buildCaseGeometry(manifest, blobs);
  return { manifest, geometry, hashesChecked, manifestBytes: manifestBytes.byteLength, blobBytes };
}
