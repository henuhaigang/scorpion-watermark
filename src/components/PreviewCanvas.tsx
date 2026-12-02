import { Stage, Layer, Image as KonvaImage, Text } from 'react-konva'
import { useEffect, useState, useMemo } from 'react'
import { invoke } from '@tauri-apps/api/core'
import type { PDFDocumentLoadingTask, PDFDocumentProxy } from 'pdfjs-dist'
import { useWatermarkStore } from '../store/useWatermarkStore'

interface PreviewCanvasProps {
  filePath: string | null
}

const MAX_STAGE_WIDTH = 800
const MAX_STAGE_HEIGHT = 600

interface LayoutItem {
  x: number
  y: number
  rotation: number
}

interface LayoutResult {
  items: LayoutItem[]
  font_size: number
  text_width: number
  text_height: number
  text: string
  lines: string[]
  font_auto_shrunk: boolean
  missing_glyphs: string[]
}

const LINE_HEIGHT_BASE = 1.0
const CJK_FONT_FAMILY = "'Scorpion Watermark SC', sans-serif"
let pdfWorkerBootstrapUrl: string | null = null

function ensurePromiseWithResolvers() {
  const promiseConstructor = Promise as PromiseConstructor & {
    withResolvers?: <T>() => {
      promise: Promise<T>
      resolve: (value: T | PromiseLike<T>) => void
      reject: (reason?: unknown) => void
    }
  }
  if (promiseConstructor.withResolvers) return

  promiseConstructor.withResolvers = <T,>() => {
    let resolve!: (value: T | PromiseLike<T>) => void
    let reject!: (reason?: unknown) => void
    const promise = new Promise<T>((resolvePromise, rejectPromise) => {
      resolve = resolvePromise
      reject = rejectPromise
    })
    return { promise, resolve, reject }
  }
}

function getPdfWorkerBootstrapUrl(workerUrl: string) {
  if (!pdfWorkerBootstrapUrl) {
    const resolvedWorkerUrl = new URL(workerUrl, window.location.href).href
    const bootstrap = `
      if (typeof Promise.withResolvers !== 'function') {
        Promise.withResolvers = function () {
          let resolve
          let reject
          const promise = new Promise((resolvePromise, rejectPromise) => {
            resolve = resolvePromise
            reject = rejectPromise
          })
          return { promise, resolve, reject }
        }
      }
      if (typeof ArrayBuffer.prototype.transferToFixedLength !== 'function') {
        ArrayBuffer.prototype.transferToFixedLength = function (length) {
          return this.slice(0, length)
        }
      }
      import(${JSON.stringify(resolvedWorkerUrl)})
    `
    pdfWorkerBootstrapUrl = URL.createObjectURL(new Blob([bootstrap], { type: 'text/javascript' }))
  }
  return pdfWorkerBootstrapUrl
}

export default function PreviewCanvas({ filePath }: PreviewCanvasProps) {
  const [image, setImage] = useState<HTMLImageElement | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [imageSize, setImageSize] = useState<{ width: number; height: number } | null>(null)
  const [layout, setLayout] = useState<LayoutResult | null>(null)
  const [stageSize, setStageSize] = useState({ width: MAX_STAGE_WIDTH, height: MAX_STAGE_HEIGHT })
  const [pdfDocument, setPdfDocument] = useState<PDFDocumentProxy | null>(null)
  const [pdfPage, setPdfPage] = useState(1)
  const [pdfPageCount, setPdfPageCount] = useState(0)
  const [fontReady, setFontReady] = useState(false)
  const config = useWatermarkStore((s) => s.config)

  // Konva 的 Text 依赖 canvas measureText 排版，字体未加载完会用 fallback 字体
  // 测量并绘制，导致文字重叠/错位。必须等字体就绪后再排版。
  useEffect(() => {
    let cancelled = false

    const load = async () => {
      if (typeof document === 'undefined' || !document.fonts) {
        if (!cancelled) setFontReady(true)
        return
      }
      try {
        // 用当前水印文字触发具体字形的加载
        await document.fonts.load(`400 32px 'Scorpion Watermark SC'`, config.visible.text || '水印')
        await document.fonts.ready
      } catch (err) {
        console.error('水印字体加载失败，回退到系统字体:', err)
      }
      if (!cancelled) setFontReady(true)
    }

    load()
    return () => {
      cancelled = true
    }
  }, [config.visible.text])

  useEffect(() => {
    setImage(null)
    setImageSize(null)
    setLayout(null)
    setPdfDocument(null)
    setPdfPage(1)
    setPdfPageCount(0)

    if (!filePath) {
      setError(null)
      setLoading(false)
      return
    }

    let cancelled = false
    setLoading(true)
    setError(null)

    if (filePath.toLowerCase().endsWith('.pdf')) {
      let loadingTask: PDFDocumentLoadingTask | null = null
      invoke<number[]>('read_file', { path: filePath })
        .then(async (bytes) => {
          if (cancelled) return null
          ensurePromiseWithResolvers()
          const [pdfjs, worker] = await Promise.all([
            import('pdfjs-dist/legacy/build/pdf.mjs'),
            import('pdfjs-dist/legacy/build/pdf.worker.min.mjs?url'),
          ])
          pdfjs.GlobalWorkerOptions.workerSrc = getPdfWorkerBootstrapUrl(worker.default)
          loadingTask = pdfjs.getDocument({ data: Uint8Array.from(bytes) })
          return loadingTask.promise
        })
        .then((document) => {
          if (cancelled || !document) return
          setPdfPageCount(document.numPages)
          setPdfDocument(document)
        })
        .catch((err: unknown) => {
          if (!cancelled) {
            setError(`PDF 加载失败：${String(err)}`)
            setLoading(false)
          }
        })

      return () => {
        cancelled = true
        if (loadingTask) void loadingTask.destroy()
      }
    }

    invoke<number[]>('generate_preview', { path: filePath })
      .then((bytes) => {
        if (cancelled) return
        const blob = new Blob([new Uint8Array(bytes)], { type: 'image/jpeg' })
        const url = URL.createObjectURL(blob)
        const img = new window.Image()
        img.onload = () => {
          if (!cancelled) {
            setImage(img)
            setImageSize({ width: img.naturalWidth, height: img.naturalHeight })
            setLoading(false)
          }
          URL.revokeObjectURL(url)
        }
        img.onerror = () => {
          if (!cancelled) {
            setError('加载图片失败')
            setLoading(false)
          }
          URL.revokeObjectURL(url)
        }
        img.src = url
      })
      .catch((err) => {
        if (!cancelled) {
          setError(String(err))
          setLoading(false)
        }
      })

    return () => {
      cancelled = true
    }
  }, [filePath])

  useEffect(() => {
    if (!pdfDocument) return

    let cancelled = false
    setLoading(true)
    pdfDocument.getPage(pdfPage)
      .then((page) => {
        const baseViewport = page.getViewport({ scale: 1 })
        const scale = Math.min(
          MAX_STAGE_WIDTH / baseViewport.width,
          MAX_STAGE_HEIGHT / baseViewport.height,
          1,
        )
        const viewport = page.getViewport({ scale })
        const canvas = document.createElement('canvas')
        canvas.width = Math.ceil(viewport.width)
        canvas.height = Math.ceil(viewport.height)
        const context = canvas.getContext('2d')
        if (!context) throw new Error('无法创建 PDF 页面画布')

        return page.render({ canvas, canvasContext: context, viewport }).promise.then(() => canvas)
      })
      .then((canvas) => {
        if (cancelled) return
        const img = new window.Image()
        img.onload = () => {
          if (cancelled) return
          setImage(img)
          setImageSize({ width: img.naturalWidth, height: img.naturalHeight })
          setLoading(false)
        }
        img.onerror = () => {
          if (cancelled) return
          setError('PDF 页面渲染失败')
          setLoading(false)
        }
        img.src = canvas.toDataURL('image/png')
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setError(`PDF 页面渲染失败：${String(err)}`)
          setLoading(false)
        }
      })

    return () => {
      cancelled = true
    }
  }, [pdfDocument, pdfPage])

  useEffect(() => {
    if (!imageSize) return

    const scale = Math.min(MAX_STAGE_WIDTH / imageSize.width, MAX_STAGE_HEIGHT / imageSize.height, 1.0)
    const w = Math.round(imageSize.width * scale)
    const h = Math.round(imageSize.height * scale)
    setStageSize({ width: w, height: h })
  }, [imageSize])

  useEffect(() => {
    if (!imageSize || !fontReady) return
    if (!config.visible.enabled || !config.visible.text) {
      setLayout(null)
      return
    }

    let cancelled = false

    invoke<LayoutResult>('calculate_layout', {
      canvasWidth: imageSize.width,
      canvasHeight: imageSize.height,
      config: config.visible,
    })
      .then((result) => {
        if (cancelled) return
        const scale = Math.min(MAX_STAGE_WIDTH / imageSize.width, MAX_STAGE_HEIGHT / imageSize.height, 1.0)
        const scaledResult: LayoutResult = {
          ...result,
          font_size: result.font_size * scale,
          text_width: result.text_width * scale,
          text_height: result.text_height * scale,
          items: result.items.map((item) => ({
            ...item,
            x: item.x * scale,
            y: item.y * scale,
          })),
        }
        setLayout(scaledResult)
      })
      .catch((err) => {
        if (!cancelled) {
          console.error('calculate_layout 失败:', err)
        }
      })

    return () => {
      cancelled = true
    }
  }, [imageSize, config.visible, fontReady])

  const watermarkElements = useMemo(() => {
    if (!layout || !config.visible.enabled || !config.visible.text) return null

    // Konva 的 lineHeight 是**倍数**（内部再乘 fontSize 得到像素行高），
    // 见 konva/lib/shapes/Text.js: lineHeightPx = lineHeight * fontSize。
    // 早前误传像素值，导致实际行高被放大 fontSize 倍：字号越大偏移越严重，
    // 表现为「画布一角有空白，只有缩小字体才正常」。
    const lineHeight = LINE_HEIGHT_BASE + Math.max(config.visible.lineSpacing, 0)

    return layout.items.map((item, index) => (
      <Text
        key={index}
        text={layout.text}
        x={item.x}
        y={item.y}
        fontSize={layout.font_size}
        fontFamily={CJK_FONT_FAMILY}
        lineHeight={lineHeight}
        fill={config.visible.color}
        opacity={config.visible.opacity}
        rotation={item.rotation}
        offsetX={layout.text_width / 2}
        offsetY={(lineHeight * layout.font_size * layout.lines.length) / 2}
      />
    ))
  }, [layout, config.visible])

  if (!filePath) {
    return null
  }

  if (loading) {
    return (
      <div style={{ color: '#666', fontSize: '14px', width: '100%', height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center', minHeight: 300 }}>
        加载预览中...
      </div>
    )
  }

  if (error) {
    return (
      <div style={{ color: '#d32f2f', fontSize: '14px', width: '100%', height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center', minHeight: 300 }}>
        错误：{error}
      </div>
    )
  }

  return (
    <div style={{ width: '100%', height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center', overflow: 'hidden', position: 'relative' }}>
      <Stage width={stageSize.width} height={stageSize.height}>
        <Layer>
          {image && (
            <KonvaImage
              image={image}
              width={stageSize.width}
              height={stageSize.height}
              listening={false}
            />
          )}
          {watermarkElements}
        </Layer>
      </Stage>
      {layout && layout.missing_glyphs.length > 0 && (
        <div style={{ marginTop: '6px', fontSize: '12px', color: '#d32f2f', textAlign: 'center' }}>
          字体缺少这些字符，将显示为方块或回退字体：{layout.missing_glyphs.join(' ')}
        </div>
      )}
      {layout?.font_auto_shrunk && (
        <div style={{ marginTop: '8px', fontSize: '12px', color: '#e08600', textAlign: 'center' }}>
          文字较长，已自动缩小字号并换行以完整显示
        </div>
      )}
      {pdfPageCount > 0 && (
        <div style={{
          position: 'absolute',
          top: 12,
          left: '50%',
          transform: 'translateX(-50%)',
          display: 'flex',
          alignItems: 'center',
          gap: 12,
          padding: '6px 10px',
          borderRadius: 8,
          background: 'rgba(255,255,255,0.94)',
          boxShadow: '0 1px 5px rgba(0,0,0,0.16)',
          zIndex: 2,
        }}>
          <button
            type="button"
            aria-label="上一页"
            disabled={pdfPage <= 1}
            onClick={() => setPdfPage((page) => Math.max(1, page - 1))}
          >
            ‹
          </button>
          <span style={{ fontSize: 13 }}>{pdfPage} / {pdfPageCount}</span>
          <button
            type="button"
            aria-label="下一页"
            disabled={pdfPage >= pdfPageCount}
            onClick={() => setPdfPage((page) => Math.min(pdfPageCount, page + 1))}
          >
            ›
          </button>
        </div>
      )}
    </div>
  )
}
