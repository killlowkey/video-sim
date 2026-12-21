import { formatBytes } from '../api'

export interface UploadedEventImage {
  name: string
  dataUrl: string
  base64: string
  bytes: number
}

export function formatEventTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString('zh-CN', { hour12: false })
  } catch {
    return String(tsMs)
  }
}

export function base64ByteLength(b64: string): number {
  const clean = b64.replace(/\s+/g, '')
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0
  return Math.max(0, Math.floor((clean.length * 3) / 4) - padding)
}

async function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result || ''))
    reader.onerror = () => reject(new Error('读取图片文件失败'))
    reader.readAsDataURL(file)
  })
}

async function loadImageElement(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    img.onload = () => resolve(img)
    img.onerror = () => reject(new Error('无法解码图片文件，请选择有效的 JPG / PNG / WebP 图片'))
    img.src = src
  })
}

/**
 * Convert an uploaded local photo into a valid JPEG within `maxBytes`.
 * Keeps original JPEG bytes untouched when already JPEG and under limit.
 */
export async function prepareEventJpeg(file: File, maxBytes: number): Promise<UploadedEventImage> {
  const dataUrl = await readFileAsDataUrl(file)
  const img = await loadImageElement(dataUrl)
  const commaIdx = dataUrl.indexOf(',')
  const rawBase64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl
  const isJpeg = rawBase64.startsWith('/9j/')
  if (isJpeg && file.size > 0 && file.size <= maxBytes) {
    return {
      name: file.name,
      dataUrl,
      base64: rawBase64,
      bytes: base64ByteLength(rawBase64),
    }
  }

  const canvas = document.createElement('canvas')
  const ctx = canvas.getContext('2d')
  if (!ctx) throw new Error('浏览器不支持 Canvas 图片转码')

  let width = img.naturalWidth || img.width || 640
  let height = img.naturalHeight || img.height || 360
  const maxDim = 1920
  if (width > maxDim || height > maxDim) {
    const scale = maxDim / Math.max(width, height)
    width = Math.max(1, Math.round(width * scale))
    height = Math.max(1, Math.round(height * scale))
  }

  let quality = 0.9
  for (let attempt = 0; attempt < 6; attempt += 1) {
    canvas.width = width
    canvas.height = height
    ctx.fillStyle = '#000000'
    ctx.fillRect(0, 0, width, height)
    ctx.drawImage(img, 0, 0, width, height)
    const jpegUrl = canvas.toDataURL('image/jpeg', quality)
    const b64 = jpegUrl.slice(jpegUrl.indexOf(',') + 1)
    const bytes = base64ByteLength(b64)
    if (bytes <= maxBytes) {
      return {
        name: file.name,
        dataUrl: jpegUrl,
        base64: b64,
        bytes,
      }
    }
    if (quality > 0.5) {
      quality = Math.max(0.45, quality - 0.15)
    } else {
      width = Math.max(160, Math.round(width * 0.75))
      height = Math.max(90, Math.round(height * 0.75))
    }
  }
  throw new Error(`图片压缩后仍超过上限 (${formatBytes(maxBytes)})`)
}
