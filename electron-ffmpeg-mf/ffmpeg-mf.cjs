// Builds and installs the ffmpeg.dll proxy: Electron's patent-free ffmpeg.dll, renamed ffmpeg_real.dll, with this
// crate's DLL in front that hands AAC and H.264 to Windows' own decoders. Run it from your Electron app's folder (it
// finds node_modules/electron from there), or name that package with --electron <dir>.
//
//   node ffmpeg-mf.cjs build             download Electron's free ffmpeg for this Electron (checked against its
//                                        release's SHASUMS256.txt, Electron's checksums.json and pinned.json), write
//                                        the forwarders from its exports, build the proxy with cargo, into ./out
//   node ffmpeg-mf.cjs install [dir]     put the pair in an Electron folder (default node_modules/electron/dist)
//   node ffmpeg-mf.cjs check [dir]       say whether a folder carries the proxy and the free DLL it was made for
//   node ffmpeg-mf.cjs free [dir]        the free DLL alone as ffmpeg.dll (to compare)
//   node ffmpeg-mf.cjs proprietary [dir] Electron's own ffmpeg.dll back, from its cached zip (to compare)
//   node ffmpeg-mf.cjs pin               after an Electron upgrade: see whether its FFmpeg is still the one the
//                                        proxy's struct offsets were read from (README, "Electron upgrades")
//
//   --debug-log <file>                   (build) a diagnostic build that logs to that file from every process,
//                                        sandboxed renderers too; `check` refuses it, so it can't ship by mistake
//
// For a packaging step, require it: install(dir, built(), { stamp: false }) then check(dir).
const { execFileSync } = require('child_process')
const crypto = require('crypto')
const fs = require('fs')
const os = require('os')
const path = require('path')
const zlib = require('zlib')

const crate = __dirname
const out = path.join(crate, 'out')
const pinnedFile = path.join(crate, 'pinned.json')
const OURS = ['avcodec_find_decoder', 'avcodec_parameters_to_context', 'av_log_set_level', 'av_read_frame', 'av_seek_frame', 'avformat_close_input']
const MARK = 'ELECTRON-FFMPEG-MF electron='
const STAMP = 'ffmpeg-mf.json'

const sha256 = (b) => crypto.createHash('sha256').update(b).digest('hex')
const pinned = () => JSON.parse(fs.readFileSync(pinnedFile, 'utf8'))

let electronDirGiven = process.env.ELECTRON_DIR
/** The electron npm package's folder: --electron, ELECTRON_DIR, or the one the current folder's app resolves. */
function electronDir() {
  if (electronDirGiven) return path.resolve(electronDirGiven)
  try {
    return path.dirname(require.resolve('electron/package.json', { paths: [process.cwd()] }))
  } catch {
    throw new Error('No electron package found from this folder: run this from your Electron app, or pass --electron <path to node_modules/electron>')
  }
}
const electronVersion = () => require(path.join(electronDir(), 'package.json')).version
const electronChecksums = () => require(path.join(electronDir(), 'checksums.json'))

/** A PE file's exports (name, and the forwarder string if it is one), link time stamp and image size. */
function pe(buf) {
  const at = buf.readUInt32LE(0x3c)
  if (buf.toString('latin1', at, at + 4) !== 'PE\0\0') throw new Error('not a PE file')
  const sections = buf.readUInt16LE(at + 6)
  const optSize = buf.readUInt16LE(at + 20)
  const opt = at + 24
  if (buf.readUInt16LE(opt) !== 0x20b) throw new Error('not a 64-bit PE file')
  const imageSize = buf.readUInt32LE(opt + 56)
  const exportRva = buf.readUInt32LE(opt + 112)
  const exportSize = buf.readUInt32LE(opt + 116)
  const secs = []
  for (let i = 0; i < sections; i++) {
    const s = opt + optSize + i * 40
    secs.push({ va: buf.readUInt32LE(s + 12), vs: buf.readUInt32LE(s + 8), raw: buf.readUInt32LE(s + 20), rs: buf.readUInt32LE(s + 16) })
  }
  const off = (rva) => {
    const s = secs.find((x) => rva >= x.va && rva < x.va + Math.max(x.vs, x.rs))
    if (!s) throw new Error(`RVA ${rva} outside every section`)
    return rva - s.va + s.raw
  }
  const str = (o) => buf.toString('latin1', o, buf.indexOf(0, o))
  const exports = []
  if (exportRva) {
    const e = off(exportRva)
    const n = buf.readUInt32LE(e + 24)
    const funcs = off(buf.readUInt32LE(e + 28))
    const names = off(buf.readUInt32LE(e + 32))
    const ords = off(buf.readUInt32LE(e + 36))
    for (let i = 0; i < n; i++) {
      const name = str(off(buf.readUInt32LE(names + i * 4)))
      const rva = buf.readUInt32LE(funcs + buf.readUInt16LE(ords + i * 2) * 4)
      const forward = rva >= exportRva && rva < exportRva + exportSize ? str(off(rva)) : null
      exports.push({ name, forward })
    }
  }
  return { stamp: buf.readUInt32LE(at + 8), imageSize, exports }
}

/** One file out of a zip, by name (the zips Electron publishes are plain deflate). */
function unzipOne(zip, want) {
  let eocd = -1
  for (let i = zip.length - 22; i >= Math.max(0, zip.length - 65557); i--) if (zip.readUInt32LE(i) === 0x06054b50) { eocd = i; break }
  if (eocd < 0) throw new Error('not a zip file')
  let p = zip.readUInt32LE(eocd + 16)
  const count = zip.readUInt16LE(eocd + 10)
  for (let i = 0; i < count; i++) {
    if (zip.readUInt32LE(p) !== 0x02014b50) throw new Error('bad zip directory')
    const method = zip.readUInt16LE(p + 10)
    const csize = zip.readUInt32LE(p + 20)
    const nlen = zip.readUInt16LE(p + 28)
    const xlen = zip.readUInt16LE(p + 30)
    const clen = zip.readUInt16LE(p + 32)
    const local = zip.readUInt32LE(p + 42)
    const name = zip.toString('utf8', p + 46, p + 46 + nlen)
    if (name === want) {
      const start = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28)
      const data = zip.subarray(start, start + csize)
      if (method === 0) return Buffer.from(data)
      if (method === 8) return zlib.inflateRawSync(data)
      throw new Error(`zip method ${method}`)
    }
    p += 46 + nlen + xlen + clen
  }
  throw new Error(`${want} isn't in the zip`)
}

async function fetchBuf(url) {
  const r = await fetch(url, { redirect: 'follow' })
  if (!r.ok) throw new Error(`${url}: ${r.status}`)
  return Buffer.from(await r.arrayBuffer())
}

/** Electron's free ffmpeg zip for this version, from the cache or its release, with all three hashes agreeing. */
async function freeZip() {
  const pin = pinned()
  const ver = electronVersion()
  if (ver !== pin.electron) {
    throw new Error(`Electron is ${ver} but the proxy was made for ${pin.electron}. Run node ffmpeg-mf.cjs pin and follow the README (Electron upgrades).`)
  }
  const name = `ffmpeg-v${ver}-win32-x64.zip`
  const cache = path.join(out, 'cache')
  fs.mkdirSync(cache, { recursive: true })
  const file = path.join(cache, name)
  const base = `https://github.com/electron/electron/releases/download/v${ver}/`
  const local = electronChecksums()[name]
  if (!fs.existsSync(file)) {
    const sums = (await fetchBuf(base + 'SHASUMS256.txt')).toString('utf8')
    const line = sums.split('\n').find((l) => l.trim().endsWith(name))
    if (!line) throw new Error(`${name} isn't in the release's SHASUMS256.txt`)
    const zip = await fetchBuf(base + name)
    const got = sha256(zip)
    const listed = line.trim().split(/\s+/)[0]
    if (got !== listed || got !== local || got !== pin.freeZipSha256) throw new Error(`${name}: sha256 ${got}, the release says ${listed}, Electron's checksums.json ${local}, pinned.json ${pin.freeZipSha256}`)
    fs.writeFileSync(file, zip)
  }
  const zip = fs.readFileSync(file)
  const got = sha256(zip)
  if (got !== local || got !== pin.freeZipSha256) throw new Error(`cached ${name} is ${got}; expected ${pin.freeZipSha256}`)
  return zip
}

function cargoPath() {
  const home = path.join(os.homedir(), '.cargo', 'bin', 'cargo.exe')
  if (fs.existsSync(home)) return home
  try {
    execFileSync('cargo', ['--version'], { stdio: 'ignore' })
    return 'cargo'
  } catch {
    throw new Error('Rust is needed to build the proxy: install it from https://rustup.rs (the x86_64-pc-windows-gnu or -msvc toolchain), then run this again.')
  }
}

/**
 * The environment for cargo, with the build PC's folders written as names of their own in what it makes (rustc's
 * --remap-path-prefix): Rust keeps the source path of every library in the binary, user folder and all.
 */
function cargoEnv(env = process.env) {
  const home = os.homedir()
  const cargoHome = env.CARGO_HOME || path.join(home, '.cargo')
  const rustupHome = env.RUSTUP_HOME || path.join(home, '.rustup')
  // rustc matches a folder's start letter for letter, and a drive's letter comes either way, so each folder both ways.
  // The more particular after: rustc applies the last that matches.
  const both = (dir, to) => [...new Set([dir[0].toUpperCase() + dir.slice(1), dir[0].toLowerCase() + dir.slice(1)])].map((d) => [d, to])
  const remaps = [...both(home, '~'), ...both(rustupHome, '/rustup'), ...both(cargoHome, '/cargo'), ...both(crate, '/ffmpeg-mf')]
  const given = env.CARGO_ENCODED_RUSTFLAGS ? env.CARGO_ENCODED_RUSTFLAGS.split('\x1f') : (env.RUSTFLAGS || '').split(/\s+/).filter(Boolean)
  const flags = [...given, ...remaps.map(([from, to]) => `--remap-path-prefix=${from}=${to}`)]
  const res = { ...env, CARGO_ENCODED_RUSTFLAGS: flags.join('\x1f') }
  delete res.RUSTFLAGS
  return res
}

async function build({ debugLog } = {}) {
  const pin = pinned()
  const rev = /FFMPEG_REVISION: &str = "([0-9a-f]+)"/.exec(fs.readFileSync(path.join(crate, 'src', 'av.rs'), 'utf8'))?.[1]
  if (rev !== pin.ffmpegRevision) throw new Error(`src/av.rs is for FFmpeg ${rev}, pinned.json says ${pin.ffmpegRevision}`)
  const real = unzipOne(await freeZip(), 'ffmpeg.dll')
  const realSha = sha256(real)
  if (pin.freeDllSha256 && realSha !== pin.freeDllSha256) throw new Error(`the free ffmpeg.dll is ${realSha}, pinned.json says ${pin.freeDllSha256}`)
  const info = pe(real)
  const names = info.exports.map((e) => e.name)
  for (const n of OURS) if (!names.includes(n)) throw new Error(`the free ffmpeg.dll has no ${n}`)
  fs.mkdirSync(out, { recursive: true })
  const def = path.join(out, 'forward.def')
  fs.writeFileSync(def, 'EXPORTS\n' + names.filter((n) => !OURS.includes(n)).map((n) => `    ${n} = ffmpeg_real.${n}\n`).join(''))
  const env = {
    ...cargoEnv(),
    FFMPEG_MF_DEF: def,
    FFMPEG_MF_REAL_STAMP: String(info.stamp),
    FFMPEG_MF_REAL_IMAGE_SIZE: String(info.imageSize),
    FFMPEG_MF_REAL_SHA256: realSha,
    FFMPEG_MF_ELECTRON: pin.electron,
    CARGO_TARGET_DIR: path.join(crate, 'target')
  }
  if (debugLog) env.FFMPEG_MF_DEBUG_LOGFILE = path.resolve(debugLog)
  else delete env.FFMPEG_MF_DEBUG_LOGFILE
  execFileSync(cargoPath(), ['build', '--release', '--quiet'], { cwd: crate, env, stdio: 'inherit' })
  const built = fs.readFileSync(path.join(crate, 'target', 'release', 'ffmpeg.dll'))
  // The proxy must offer every name the free DLL does, the forwarded ones pointing at it, ours its own code.
  const mine = pe(built)
  const byName = new Map(mine.exports.map((e) => [e.name, e]))
  for (const n of names) {
    const e = byName.get(n)
    if (!e) throw new Error(`the built ffmpeg.dll doesn't export ${n}`)
    if (OURS.includes(n) ? e.forward : e.forward !== `ffmpeg_real.${n}`) throw new Error(`the built ffmpeg.dll exports ${n} wrongly (${e.forward ?? 'its own'})`)
  }
  if (!built.includes(Buffer.from(`${MARK}${pin.electron} real-sha256=${realSha}`))) throw new Error('the built ffmpeg.dll lacks its marker')
  fs.writeFileSync(path.join(out, 'ffmpeg.dll'), built)
  fs.writeFileSync(path.join(out, 'ffmpeg_real.dll'), real)
  const manifest = { electron: pin.electron, ffmpegRevision: pin.ffmpegRevision, freeDllSha256: realSha, proxySha256: sha256(built), exports: names.length, ...(debugLog ? { debugLog: path.resolve(debugLog) } : {}) }
  fs.writeFileSync(path.join(out, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n')
  console.log(`Built the ffmpeg.dll proxy for Electron ${pin.electron}: ${names.length - OURS.length} functions forwarded to the free ffmpeg.dll, ${OURS.length} its own${debugLog ? ` (diagnostic build, logging to ${debugLog})` : ''}`)
  if (!pin.freeDllSha256) {
    // Just pinned for a new Electron (pin): this is the free DLL from the zip whose hash was checked three ways.
    fs.writeFileSync(pinnedFile, JSON.stringify({ ...pin, freeDllSha256: realSha }, null, 2) + '\n')
    console.log(`pinned.json: freeDllSha256 ${realSha}`)
  }
  return manifest
}

/** The built pair, if there is one for the pinned Electron. */
function built() {
  const f = path.join(out, 'manifest.json')
  if (!fs.existsSync(f)) return null
  const m = JSON.parse(fs.readFileSync(f, 'utf8'))
  const pin = pinned()
  if (m.electron !== pin.electron || m.ffmpegRevision !== pin.ffmpegRevision || (pin.freeDllSha256 && m.freeDllSha256 !== pin.freeDllSha256)) return null
  return m
}

/** What a folder's ffmpeg.dll is: 'proxy' (with the free DLL it was made for beside it, or not), 'free', 'proprietary'. */
function inspect(dir) {
  const dll = path.join(dir, 'ffmpeg.dll')
  if (!fs.existsSync(dll)) return { kind: 'missing' }
  const b = fs.readFileSync(dll)
  const at = b.indexOf(MARK)
  if (at >= 0) {
    const mark = b.toString('latin1', at, b.indexOf(0, at))
    const want = /real-sha256=([0-9a-f]{64})/.exec(mark)?.[1]
    const realFile = path.join(dir, 'ffmpeg_real.dll')
    const realSha = fs.existsSync(realFile) ? sha256(fs.readFileSync(realFile)) : null
    return { kind: 'proxy', mark, matches: !!want && want === realSha, realSha, proxySha: sha256(b) }
  }
  const sha = sha256(b)
  const pin = pinned()
  if (sha === pin.freeDllSha256) return { kind: 'free', sha }
  return { kind: 'proprietary', sha }
}

/**
 * Throws unless the folder has the proxy built here (byte for byte: an older build carries the same marker), made for
 * the pinned Electron's free DLL, and that DLL beside it.
 */
function check(dir, { allowDebug = false, manifest = built() } = {}) {
  const pin = pinned()
  const what = inspect(dir)
  if (what.kind !== 'proxy') throw new Error(`${dir} has ${what.kind === 'missing' ? 'no ffmpeg.dll' : `the ${what.kind} ffmpeg.dll`}, not the proxy`)
  if (!what.matches) throw new Error(`${dir}: ffmpeg_real.dll isn't the free DLL the proxy was made for`)
  if (!what.mark.includes(`electron=${pin.electron} `) || !what.mark.includes(`ffmpeg=${pin.ffmpegRevision}`)) throw new Error(`${dir}: the proxy was made for another Electron or FFmpeg (${what.mark})`)
  if (what.mark.includes(' debug-log') && !allowDebug) throw new Error(`${dir}: that's a diagnostic build of the proxy (it logs to a file); build it again without --debug-log`)
  if (pin.freeDllSha256 && what.realSha !== pin.freeDllSha256) throw new Error(`${dir}: ffmpeg_real.dll isn't Electron ${pin.electron}'s free ffmpeg.dll`)
  if (!manifest) throw new Error(`${dir}: there's no built ffmpeg.dll for this Electron to check it against: run node ffmpeg-mf.cjs build`)
  if (what.proxySha !== manifest.proxySha256) throw new Error(`${dir}: its ffmpeg.dll (${what.proxySha}) isn't the one built here (${manifest.proxySha256}): install it again`)
  return what
}

/** Refuses a folder an Electron is running from: swapping its DLLs under it would fail, or worse, half succeed. */
function guard(dir) {
  const real = fs.realpathSync(dir)
  const ps = `Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith('${real.replaceAll("'", "''")}\\', 'OrdinalIgnoreCase') } | ForEach-Object { "$($_.ProcessId) $($_.Name)" }`
  const procs = execFileSync('powershell', ['-NoProfile', '-Command', ps], { encoding: 'utf8' }).trim()
  if (procs) throw new Error(`${real} is in use (${procs.split(/\r?\n/).join(', ')}): quit what's running from there first`)
}

/** Writes a file over one that may be loaded: a running app has its DLLs open, so say that instead of failing oddly. */
function put(file, data) {
  const tmp = `${file}.new`
  fs.writeFileSync(tmp, data)
  try {
    fs.renameSync(tmp, file)
  } catch (e) {
    fs.rmSync(tmp, { force: true })
    if (e.code === 'EPERM' || e.code === 'EBUSY' || e.code === 'EACCES') throw new Error(`${file} is in use: quit what's running from ${path.dirname(file)} first`)
    throw e
  }
}

/**
 * Puts the built pair in an Electron folder. `stamp` leaves a note of what's there for installIfBuilt's quick look, for
 * development folders only: leave it off when installing into an app being packaged.
 */
function install(dir, m = built(), { stamp = true } = {}) {
  if (!m) throw new Error('No built ffmpeg.dll for this Electron: run node ffmpeg-mf.cjs build first')
  guard(dir)
  put(path.join(dir, 'ffmpeg_real.dll'), fs.readFileSync(path.join(out, 'ffmpeg_real.dll')))
  put(path.join(dir, 'ffmpeg.dll'), fs.readFileSync(path.join(out, 'ffmpeg.dll')))
  check(dir, { allowDebug: !!m.debugLog, manifest: m })
  if (stamp) fs.writeFileSync(path.join(dir, STAMP), JSON.stringify({ proxySha256: m.proxySha256, freeDllSha256: m.freeDllSha256 }) + '\n')
  else fs.rmSync(path.join(dir, STAMP), { force: true })
}

/**
 * For a postinstall hook (npm install puts Electron's own DLL back): quick (sizes and a stamp, no hashing) unless
 * something changed. Never throws: returns 'not built', 'in place', 'installed', or 'not installed: <why>'.
 */
function installIfBuilt(dir) {
  try {
    const pin = pinned()
    const ver = electronVersion()
    if (ver !== pin.electron) return `not installed: Electron is ${ver} but pinned.json is for ${pin.electron}: run node ffmpeg-mf.cjs pin, then build (README, Electron upgrades)`
    const m = built()
    if (!m && fs.existsSync(path.join(out, 'manifest.json'))) return `not installed: ./out was made for another Electron than ${pin.electron}: build again`
    if (!m) return 'not built'
    const stamp = path.join(dir, STAMP)
    const same = fs.existsSync(stamp) && JSON.parse(fs.readFileSync(stamp, 'utf8')).proxySha256 === m.proxySha256 &&
      fs.statSync(path.join(dir, 'ffmpeg.dll')).size === fs.statSync(path.join(out, 'ffmpeg.dll')).size &&
      fs.existsSync(path.join(dir, 'ffmpeg_real.dll')) && fs.statSync(path.join(dir, 'ffmpeg_real.dll')).size === fs.statSync(path.join(out, 'ffmpeg_real.dll')).size
    if (same) return 'in place'
    install(dir, m)
    return 'installed'
  } catch (e) {
    return `not installed: ${e.message}`
  }
}

/** Electron's own (proprietary) ffmpeg.dll, from the app zip @electron/get keeps in its cache. */
function proprietary() {
  const ver = electronVersion()
  const name = `electron-v${ver}-win32-x64.zip`
  const want = electronChecksums()[name]
  const cacheRoot = process.env.electron_config_cache || path.join(process.env.LOCALAPPDATA || '', 'electron', 'Cache')
  for (const d of fs.existsSync(cacheRoot) ? fs.readdirSync(cacheRoot) : []) {
    const f = path.join(cacheRoot, d, name)
    if (fs.existsSync(f)) {
      const zip = fs.readFileSync(f)
      if (sha256(zip) === want) return unzipOne(zip, 'ffmpeg.dll')
    }
  }
  throw new Error(`${name} isn't in Electron's download cache (${cacheRoot})`)
}

// The files the proxy's offsets and its decode hand-off were read from (README, Electron upgrades).
const STRUCT_FILES = ['libavcodec/avcodec.h', 'libavutil/frame.h', 'libavcodec/packet.h', 'libavcodec/codec.h', 'libavcodec/codec_internal.h', 'libavcodec/decode.c']

/**
 * Electron's own patches to Chromium's FFmpeg (patches/ffmpeg in its repo, listed in .patches) at one version: each
 * one's hash and the files it changes. Electron backports FFmpeg fixes there between Chromium's FFmpeg rolls, so the
 * free DLL can change with DEPS's revision the same (44.7.0 had one patch, 44.11.5 five).
 */
async function electronFfmpegPatches(ver) {
  const base = `https://raw.githubusercontent.com/electron/electron/v${ver}/patches/ffmpeg/`
  const names = (await fetchBuf(base + '.patches')).toString('utf8').split('\n').map((l) => l.trim()).filter(Boolean)
  const patches = new Map()
  for (const name of names) {
    const text = (await fetchBuf(base + name)).toString('utf8')
    patches.set(name, { sha: sha256(Buffer.from(text)), files: [...text.matchAll(/^\+\+\+ b\/(\S+)/gm)].map((m) => m[1]) })
  }
  return patches
}

async function pin() {
  const ver = electronVersion()
  const exe = path.join(electronDir(), 'dist', 'electron.exe')
  const chrome = execFileSync(exe, ['-p', 'process.versions.chrome'], { env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' }, encoding: 'utf8' }).trim()
  const deps = (await fetchBuf(`https://chromium.googlesource.com/chromium/src/+/refs/tags/${chrome}/DEPS?format=TEXT`)).toString('utf8')
  const rev = /'ffmpeg_revision':\s*'([0-9a-f]+)'/.exec(Buffer.from(deps, 'base64').toString('utf8'))?.[1]
  const p = pinned()
  console.log(`Electron ${ver}, Chromium ${chrome}, FFmpeg ${rev}`)
  if (rev !== p.ffmpegRevision) {
    console.log(`FFmpeg moved from ${p.ffmpegRevision}. The proxy's struct offsets (src/av.rs) must be checked against`)
    console.log('the new headers before pinning: see the README, Electron upgrades. Nothing was pinned.')
    process.exitCode = 1
    return
  }
  // The same revision, but Electron may have patched it since the pinned version: any patch added, changed or dropped
  // that touches a file the offsets come from (or any header of libavcodec's or libavutil's) has to be read first.
  const before = await electronFfmpegPatches(p.electron)
  const after = await electronFfmpegPatches(ver)
  const moved = [
    ...[...after].filter(([n, a]) => before.get(n)?.sha !== a.sha).map(([n, a]) => ({ name: n, files: a.files, how: before.has(n) ? 'changed' : 'added' })),
    ...[...before].filter(([n]) => !after.has(n)).map(([n, b]) => ({ name: n, files: b.files, how: 'dropped' }))
  ]
  for (const m of moved) console.log(`Electron's own FFmpeg patch ${m.how} since ${p.electron}: ${m.name} (${m.files.join(', ')})`)
  const struct = moved.filter((m) => m.files.some((f) => STRUCT_FILES.includes(f) || /^lib(avcodec|avutil)\/[^/]+\.h$/.test(f)))
  if (struct.length) {
    console.log(`${struct.map((m) => m.name).join(', ')} touch${struct.length === 1 ? 'es' : ''} what the proxy's offsets were read from: diff them against`)
    console.log('src/av.rs before pinning (README, Electron upgrades). Nothing was pinned.')
    process.exitCode = 1
    return
  }
  const name = `ffmpeg-v${ver}-win32-x64.zip`
  const zipSha = electronChecksums()[name]
  const next = { ...p, electron: ver, chromium: chrome, freeZip: name, freeZipSha256: zipSha, freeDllSha256: '' }
  fs.writeFileSync(pinnedFile, JSON.stringify(next, null, 2) + '\n')
  console.log('Same FFmpeg: pinned. Now run node ffmpeg-mf.cjs build (it fills in freeDllSha256), then test media playback.')
}

module.exports = { build, built, install, installIfBuilt, inspect, check, pe }

if (require.main === module) {
  const args = process.argv.slice(2)
  const flag = (name) => {
    const i = args.indexOf(name)
    return i >= 0 ? args.splice(i, 2)[1] : undefined
  }
  const debugLog = flag('--debug-log')
  const given = flag('--electron')
  if (given) electronDirGiven = given
  const [cmd = 'build', dirArg] = args
  ;(async () => {
    const dir = () => path.resolve(dirArg ?? path.join(electronDir(), 'dist'))
    if (cmd === 'build') await build({ debugLog })
    else if (cmd === 'install') {
      install(dir())
      console.log(`The ffmpeg.dll proxy is in ${dir()}`)
    } else if (cmd === 'check') {
      console.log(JSON.stringify(inspect(dir())))
      check(dir())
    } else if (cmd === 'free') {
      guard(dir())
      put(path.join(dir(), 'ffmpeg.dll'), fs.readFileSync(path.join(out, 'ffmpeg_real.dll')))
      fs.rmSync(path.join(dir(), 'ffmpeg_real.dll'), { force: true })
      fs.rmSync(path.join(dir(), STAMP), { force: true })
      console.log(`${dir()}: the free ffmpeg.dll alone`)
    } else if (cmd === 'proprietary') {
      guard(dir())
      put(path.join(dir(), 'ffmpeg.dll'), proprietary())
      fs.rmSync(path.join(dir(), 'ffmpeg_real.dll'), { force: true })
      fs.rmSync(path.join(dir(), STAMP), { force: true })
      console.log(`${dir()}: Electron's own ffmpeg.dll`)
    } else if (cmd === 'pin') await pin()
    else throw new Error(`unknown command ${cmd}`)
  })().catch((e) => {
    console.error(e.message)
    process.exit(1)
  })
}
