// The codecs this ffmpeg.exe must not have, and a check of an ffmpeg.exe's decoder, encoder and reader lists for them.
//
//   node check-patented.cjs path/to/ffmpeg.exe     exits 1 and names each one it finds
//
// Or require it: patentedDecoders(exe) gives the list, empty when the build is clean.
const { execFileSync } = require('child_process')

// Patented: left to Windows' own decoders (Media Foundation).
const PATENTED = ['aac', 'aac_fixed', 'aac_latm', 'aac_mf', 'eac3', 'amrnb', 'amrwb', 'libopencore_amrnb', 'libopencore_amrwb', 'wmav1', 'wmav2', 'wmapro', 'wmalossless', 'wmavoice', 'h264', 'hevc', 'libfdk_aac']

// Taken out on purpose, each with why, so one can't come back unnoticed: a codec's name, or a reader's (`demuxer:`).
const MUSEPACK = 'a pending patent application could not be traced to its end'
const DROPPED = { mpc7: MUSEPACK, mpc8: MUSEPACK, 'demuxer:mpc': MUSEPACK, 'demuxer:mpc8': MUSEPACK }

function names(exe, list) {
  const out = execFileSync(exe, ['-hide_banner', list], { encoding: 'utf8', windowsHide: true })
  // Lines like " A....D aac   AAC (Advanced Audio Coding)" or " D   mp3", after the legend that ends at " ------"
  // (" ---" for the readers).
  const rows = out.split(/\r?\n/)
  const start = rows.findIndex((l) => /^\s*-{3,}\s*$/.test(l))
  return rows.slice(start + 1).map((l) => l.trim().split(/\s+/)[1]).filter(Boolean)
}

/** What an ffmpeg.exe has that it mustn't: each one named, with why (patented, or dropped and the reason). */
function patentedDecoders(exe) {
  const have = new Set([...names(exe, '-decoders'), ...names(exe, '-encoders')])
  const readers = new Set(names(exe, '-demuxers'))
  const dropped = Object.entries(DROPPED)
    .filter(([k]) => (k.startsWith('demuxer:') ? readers.has(k.slice(8)) : have.has(k)))
    .map(([k, why]) => `${k} (${why})`)
  return [...PATENTED.filter((c) => have.has(c)), ...dropped]
}

module.exports = { PATENTED, DROPPED, patentedDecoders }

if (require.main === module) {
  const exe = process.argv[2]
  if (!exe) {
    console.error('usage: node check-patented.cjs path/to/ffmpeg.exe')
    process.exit(2)
  }
  const found = patentedDecoders(exe)
  if (found.length) {
    console.error(`${exe} has: ${found.join(', ')}`)
    process.exit(1)
  }
  console.log(`${exe}: no patented or dropped codecs`)
}
