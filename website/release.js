// 只允许官方发布目录中的安装程序，拒绝重定向、编码路径、查询参数和凭据。
function stableRelease(data) {
  if (data?.schema !== 1 || data.channel !== 'stable') throw Error('清单不兼容')
  const latest = data.latest
  if (latest === null) return null
  const file = latest?.targets?.['windows-x64']
  const installer = /^https:\/\/island\.nodelane\.net\/releases\/(?:[\w+-][\w.+-]*\/)*[\w+-][\w.+-]*-setup\.exe$/
  if (typeof file?.url !== 'string' || !installer.test(file.url)
      || !Number.isSafeInteger(file.size) || file.size <= 0
      || typeof file.sha256 !== 'string' || !/^[0-9a-f]{64}$/i.test(file.sha256)
      || typeof latest.version !== 'string' || !/^v?\d+\.\d+\.\d+$/.test(latest.version)
      || typeof latest.published_at !== 'string' || !Number.isFinite(Date.parse(latest.published_at))
      || typeof latest.notes !== 'string') throw Error('发行信息不完整')
  return { ...latest, file }
}

async function loadRelease() {
  const status = document.querySelector('#preview p')
  try {
    const response = await fetch('/updates/latest.json', {
      mode: 'same-origin', redirect: 'error', cache: 'no-cache', signal: AbortSignal.timeout(8000)
    })
    if (!response.ok) throw Error('清单不可用')
    const latest = stableRelease(await response.json())
    if (!latest) {
      status.textContent = '首个稳定版正在准备中。先试试交互，或到 GitHub 查看源码。'
      return
    }
    const { file, version, notes, published_at } = latest
    const date = new Date(published_at).toLocaleDateString('zh-CN')
    const size = (file.size / 1000000).toLocaleString('zh-CN', { maximumFractionDigits: 2 })
    document.querySelector('#info').textContent = `版本 ${version} · ${size} MB · ${date}`
    document.querySelector('#hash').textContent = file.sha256
    document.querySelector('#installer').href = file.url
    if (notes.trim()) {
      document.querySelector('details p').textContent = notes
      document.querySelector('details').hidden = false
    }
    document.querySelector('#preview').hidden = true
    document.querySelector('#release').hidden = false
  } catch {
    status.textContent = '暂时无法获取稳定版信息。可以先体验交互，或到 GitHub 查看源码。'
  }
}

document.querySelector('#copy-hash').onclick = async event => {
  const hash = document.querySelector('#hash')
  const message = event.currentTarget.querySelector('span')
  try {
    await navigator.clipboard.writeText(hash.textContent)
    message.textContent = '已复制'
  } catch {
    window.getSelection().selectAllChildren(hash)
    message.textContent = '请手动复制'
  }
}
loadRelease()
