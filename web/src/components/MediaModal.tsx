import { type ChangeEvent, useRef, useState } from 'react'
import { Film, Trash2, Upload } from 'lucide-react'
import { api, errorMessage, formatBytes, type MediaFileInfo } from '../api'
import { Modal, Notice } from './ui'

interface MediaModalProps {
  items: MediaFileInfo[]
  onClose: () => void
  onChanged: () => void
}

export function MediaModal({ items, onClose, onChanged }: MediaModalProps) {
  const inputRef = useRef<HTMLInputElement>(null)
  const [busy, setBusy] = useState(false)
  const [deletingId, setDeletingId] = useState('')
  const [error, setError] = useState('')

  async function handleFiles(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file) return
    setError('')
    setBusy(true)
    try {
      await api.uploadMedia(file)
      onChanged()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  async function handleDelete(item: MediaFileInfo) {
    if (deletingId) return
    setError('')
    setDeletingId(item.id)
    try {
      await api.deleteMedia(item.id)
      onChanged()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setDeletingId('')
    }
  }

  return (
    <Modal title="推流媒体库" onClose={onClose} busy={busy}>
      <div className="modal-body">
        <div className="upload-bar">
          <input
            ref={inputRef}
            type="file"
            accept=".mp4,.h264,.264,.mov,.mkv,.ts,.flv,.avi,.webm,video/*"
            className="sr-only"
            onChange={e => void handleFiles(e)}
          />
          <button
            type="button"
            className="btn primary sm"
            disabled={busy}
            onClick={() => inputRef.current?.click()}
          >
            <Upload size={14} />
            <span>{busy ? '解析上传中…' : '上传推流文件'}</span>
          </button>
          <span className="field-hint">支持 .mp4 / .h264 / .264 等常见视频（最大 512 MB）</span>
        </div>

        {error && <Notice>{error}</Notice>}

        <ul className="media-list">
          {items.map(item => (
            <li key={item.id} className="media-row">
              <div className="media-info">
                <span className="media-icon" aria-hidden="true">
                  <Film size={15} />
                </span>
                <div className="media-text">
                  <strong>{item.name}</strong>
                  <span className="media-meta mono">
                    {formatBytes(item.size_bytes)} · {item.frames} 帧 · {item.native_fps} fps · ~{item.natural_bitrate_kbps} kbps
                  </span>
                </div>
              </div>
              {item.builtin ? (
                <span className="proto-tag sdk">内置</span>
              ) : (
                <button
                  type="button"
                  className="btn-icon xs danger-hover"
                  aria-label={`删除 ${item.name}`}
                  disabled={deletingId === item.id}
                  onClick={() => void handleDelete(item)}
                >
                  <Trash2 size={14} />
                </button>
              )}
            </li>
          ))}
        </ul>
      </div>
    </Modal>
  )
}
