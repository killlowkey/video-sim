import { type ChangeEvent, type DragEvent, useEffect, useMemo, useRef, useState } from 'react'
import { Film, Trash2, Upload } from 'lucide-react'
import { api, errorMessage, formatBitrate, formatBytes, type MediaFileInfo } from '../api'
import { Modal, Notice, PaginationBar } from '../components/ui'

export function MediaPage({
  items,
  onChanged,
  onNotify,
}: {
  items: MediaFileInfo[]
  onChanged: () => void
  onNotify: (text: string, tone?: 'success' | 'error') => void
}) {
  const inputRef = useRef<HTMLInputElement>(null)
  const tableScrollRef = useRef<HTMLDivElement>(null)
  const [busy, setBusy] = useState(false)
  const [replacement, setReplacement] = useState<{ file: File; name: string } | null>(null)
  const [dragging, setDragging] = useState(false)
  const [deletingId, setDeletingId] = useState('')
  const [confirmId, setConfirmId] = useState('')
  const [error, setError] = useState('')
  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)

  const totalPages = Math.max(1, Math.ceil(items.length / pageSize))
  const safePage = Math.min(page, totalPages)

  useEffect(() => {
    if (page > totalPages) setPage(totalPages)
  }, [page, totalPages])

  useEffect(() => {
    setConfirmId('')
    tableScrollRef.current?.scrollTo({ top: 0 })
  }, [page, pageSize])

  const pagedItems = useMemo(() => {
    const start = (safePage - 1) * pageSize
    return items.slice(start, start + pageSize)
  }, [items, safePage, pageSize])

  async function uploadFile(file: File, replacing = false) {
    if (busy) return
    setError('')
    setBusy(true)
    try {
      const saved = await api.uploadMedia(file)
      onNotify(`${replacing ? '已替换' : '已上传'} ${saved.name}`)
      onChanged()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  function stageFile(file: File) {
    if (busy || replacement) return
    const storedName = file.name.trim().replace(/[<>:"|?*]/g, '_').toLowerCase()
    const match = items.find(item => !item.builtin && item.id.toLowerCase() === storedName)
    if (match) setReplacement({ file, name: match.name })
    else void uploadFile(file)
  }

  function handleFileChange(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (file) stageFile(file)
  }

  function handleDrop(event: DragEvent<HTMLDivElement>) {
    event.preventDefault()
    setDragging(false)
    if (busy) return
    const file = event.dataTransfer.files?.[0]
    if (file) stageFile(file)
  }

  async function handleDelete(item: MediaFileInfo) {
    if (deletingId) return
    setError('')
    setDeletingId(item.id)
    try {
      await api.deleteMedia(item.id)
      setConfirmId('')
      onNotify(`已删除 ${item.name}`)
      onChanged()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setDeletingId('')
    }
  }

  return (
    <>
      <div
        className={`dropzone${dragging ? ' dragging' : ''}`}
        onDragOver={e => {
          e.preventDefault()
          setDragging(true)
        }}
        onDragLeave={e => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
            setDragging(false)
          }
        }}
        onDrop={handleDrop}
      >
        <div className="dropzone-left">
          <span className="dropzone-icon">
            <Upload size={20} />
          </span>
          <span className="dropzone-title">
            {busy ? '解析上传中…' : '拖拽或选择视频文件'}
          </span>
        </div>

        <input
          ref={inputRef}
          type="file"
          accept=".mp4,.h264,.264,.h265,.265,.hevc,.mov,.mkv,.ts,.flv,.avi,.webm,video/*"
          className="sr-only"
          onChange={handleFileChange}
        />
        <button
          type="button"
          className="btn primary"
          disabled={busy}
          onClick={() => inputRef.current?.click()}
        >
          <Upload size={14} />
          <span>{busy ? '上传中…' : '选择文件'}</span>
        </button>
      </div>

      {error && <Notice>{error}</Notice>}
      {replacement && (
        <Modal title="替换同名媒体？" onClose={() => setReplacement(null)} size="sm">
          <div className="modal-body"><Notice>媒体库已有「{replacement.name}」。确认后将上传并替换该文件。</Notice></div>
          <footer className="modal-foot">
            <button type="button" className="btn secondary" data-autofocus onClick={() => setReplacement(null)}>取消</button>
            <button type="button" className="btn danger-solid" onClick={() => {
              setReplacement(null)
              void uploadFile(replacement.file, true)
            }}>替换文件</button>
          </footer>
        </Modal>
      )}

      <section className="card paginated-card" aria-label="媒体文件">
        {items.length === 0 ? (
          <div className="empty-box">
            <span className="empty-icon"><Film size={22} /></span>
            <span className="empty-title">暂无媒体文件</span>
          </div>
        ) : (
          <div ref={tableScrollRef} className="table-scroll">
            <table className="apple-table">
              <thead>
                <tr>
                  <th>名称</th>
                  <th>编码 / 音轨</th>
                  <th>大小</th>
                  <th>帧数</th>
                  <th>帧率</th>
                  <th>码率</th>
                  <th className="col-right">操作</th>
                </tr>
              </thead>
              <tbody>
                {pagedItems.map(item => (
                  <tr key={item.id}>
                    <td>
                      <div className="cell-primary">
                        <Film size={15} style={{ color: 'var(--accent)', flexShrink: 0 }} />
                        <span>{item.name}</span>
                        {item.builtin && <span className="sub-tag">内置</span>}
                      </div>
                    </td>
                    <td>
                      <div className="cell-stack">
                        <span className="sub-tag mono">{item.video_codec || 'H264'}</span>
                        {item.has_audio ? (
                          <span className="sub-tag mono">
                            {item.audio_codec || 'AUDIO'}
                            {item.audio_sample_rate ? ` ${Math.round(item.audio_sample_rate / 1000)}k` : ''}
                          </span>
                        ) : (
                          <span className="cell-muted">无音轨</span>
                        )}
                      </div>
                    </td>
                    <td className="mono">{formatBytes(item.size_bytes)}</td>
                    <td className="mono">{item.frames.toLocaleString()}</td>
                    <td className="mono">{item.native_fps} fps</td>
                    <td className="mono">{formatBitrate(item.natural_bitrate_kbps)}</td>
                    <td className="col-right">
                      {item.builtin ? (
                        <span className="cell-muted">—</span>
                      ) : confirmId === item.id ? (
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn danger-solid xs"
                            disabled={deletingId === item.id}
                            onClick={() => void handleDelete(item)}
                          >
                            {deletingId === item.id ? '删除中' : '确认删除'}
                          </button>
                          <button
                            type="button"
                            className="btn ghost xs"
                            disabled={deletingId === item.id}
                            onClick={() => setConfirmId('')}
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="btn-icon sm danger-hover"
                          aria-label={`删除 ${item.name}`}
                          disabled={Boolean(deletingId)}
                          onClick={() => setConfirmId(item.id)}
                        >
                          <Trash2 size={14} />
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <PaginationBar
          total={items.length}
          unit="个文件"
          page={safePage}
          pageSize={pageSize}
          totalPages={totalPages}
          onPageChange={setPage}
          onPageSizeChange={size => {
            setPageSize(size)
            setPage(1)
          }}
        />
      </section>
    </>
  )
}
