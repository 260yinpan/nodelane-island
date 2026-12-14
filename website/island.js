const $ = selector => document.querySelector(selector)
const all = selector => document.querySelectorAll(selector)
const reduced = matchMedia('(prefers-reduced-motion: reduce)')
let still = reduced.matches

function label(button, text, icon) {
  button.setAttribute('aria-label', text)
  button.title = text
  if (icon) button.querySelector('use').setAttribute('href', `#${icon}`)
}

// 用阻尼振子的解析解逐帧推进。重定向时保留当前位置和速度，静止后停帧。
function spring(position, paint) {
  const velocity = position.map(() => 0)
  let target, omega, damping, last, frame
  function step(now) {
    const dt = Math.min((now - last) / 1000, .05)
    const decay = Math.exp(-damping * dt)
    const w = Math.sqrt(omega ** 2 - damping ** 2)
    const cos = Math.cos(w * dt)
    const sin = w ? Math.sin(w * dt) / w : dt
    let moving = false
    for (let i = 0; i < position.length; i++) {
      const x = position[i] - target[i], v = velocity[i]
      const offset = decay * (x * cos + (v + damping * x) * sin)
      const speed = decay * (v * cos - (omega ** 2 * x + damping * v) * sin)
      const active = !still && (Math.abs(offset) > .01 || Math.abs(speed) > .1)
      position[i] = target[i] + (active ? offset : 0)
      velocity[i] = active ? speed : 0
      moving ||= active
    }
    paint(...position)
    last = now
    frame = moving ? requestAnimationFrame(step) : 0
  }
  return (next, response = .42, ratio = .78) => {
    target = next
    omega = Math.PI * 2 / response
    damping = ratio * omega
    if (frame) return
    last = performance.now()
    step(last)
  }
}

const island = $('#island')
const scenes = [...all('[data-scene]')]
let scene = $('#player')
const resize = spring([104, 32, 16, 0], (width, height, radius, y) => {
  island.style.width = `${width}px`
  island.style.height = `${height}px`
  island.style.top = `${y}px`
  $('.blob').style.borderRadius = `${radius}px`
})

function fit() {
  const folded = island.classList.contains('compact')
  const attached = scene.id === 'alert' && !folded
  island.classList.toggle('attached', attached)
  resize([scene.offsetWidth, scene.offsetHeight, folded ? 28 : 50, attached ? 30 : 0],
    folded ? .34 : .42, folded ? .88 : .78)
}

function fold(folded) {
  island.classList.toggle('compact', folded)
  scene.querySelector('.identity').setAttribute('aria-expanded', !folded)
  fit()
}

for (const [index, button] of scenes.entries()) {
  button.onclick = () => {
    if (scene.id === button.dataset.scene) return fold(!island.classList.contains('compact'))
    for (const tab of scenes) tab.setAttribute('aria-pressed', tab === button)
    $('.selector').style.setProperty('--offset', `${index * 100}%`)
    scene.hidden = true
    scene = $(`#${button.dataset.scene}`)
    scene.hidden = false
    fold(false)
  }
  button.onkeydown = event => {
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return
    event.preventDefault()
    const next = scenes.at((index + (event.key === 'ArrowRight' ? 1 : -1)) % scenes.length)
    next.focus()
    next.click()
  }
}
for (const button of all('.collapse, .identity')) button.onclick = () => {
  fold(!island.classList.contains('compact'))
  scene.querySelector('.identity').focus({ preventScroll: true })
}
island.onkeydown = event => {
  if (event.key === 'Escape' && !island.classList.contains('compact')) scene.querySelector('.identity').click()
}
new ResizeObserver(fit).observe($('#home'))

// 演示曲目只在用户开启声音后本地合成；倒带、暂停或离开页面时终止余音。
const songs = [
  ['落日航线', 204, 220, '#ff8962'],
  ['月光潮汐', 176, 164.81, '#c89aff'],
  ['风过松林', 216, 196, '#76d9aa'],
]
let song = 0, elapsed = 73, playing = true, audio, volume
function silence() {
  volume?.disconnect()
  volume = null
}
function chime() {
  if (!playing || !audio || document.hidden) return
  if (!volume) {
    volume = audio.createGain()
    volume.connect(audio.destination)
  }
  const t = audio.currentTime
  const beat = Math.floor(elapsed)
  const root = [0, -5, -3, -7][Math.floor(beat / 8) % 4]
  const notes = [12, 19, 24, 16, 21, 14, 19, 26]
  function tone(step, level) {
    const node = audio.createOscillator()
    const gain = audio.createGain()
    node.frequency.value = songs[song][2] * 2 ** (step / 12)
    gain.gain.setValueAtTime(0, t)
    gain.gain.linearRampToValueAtTime(level, t + .06)
    gain.gain.exponentialRampToValueAtTime(.0001, t + 4)
    node.connect(gain).connect(volume)
    node.start()
    node.stop(t + 4)
  }
  tone(root + notes[(beat * (song * 2 + 1)) % 8], .05)
  if (beat % 2 === 0) tone(root - 12, .1)
}
const seek = $('#seek')
const clock = seconds => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`
function progress() {
  seek.value = Math.floor(elapsed)
  seek.style.setProperty('--played', `${100 * elapsed / seek.max}%`)
  $('#now').textContent = clock(elapsed)
  seek.setAttribute('aria-valuetext', clock(elapsed))
}
function changeTrack(step) {
  silence()
  song = (song + songs.length + step) % songs.length
  const [name, duration, , accent] = songs[song]
  for (const title of all('.song')) title.textContent = name
  for (const cover of all('.art')) cover.src = `echo${song}.webp`
  document.body.style.setProperty('--accent', accent)
  if (!still) $('#player .identity').animate([{ opacity: .15, filter: 'blur(5px)' }, { opacity: 1, filter: 'none' }], 280)
  elapsed = 0
  seek.max = duration
  $('#duration').textContent = clock(duration)
  progress()
  chime()
}
$('#prev').onclick = () => changeTrack(-1)
$('#next').onclick = () => changeTrack(1)
$('#toggle').onclick = () => {
  playing = !playing
  document.body.classList.toggle('paused', !playing)
  label($('#toggle'), playing ? '暂停播放' : '播放', playing ? 'pause' : 'play')
  if (playing) chime()
  else silence()
}
$('#sound').onclick = () => {
  if (audio) {
    silence()
    audio.close()
    audio = null
  } else {
    audio = new AudioContext()
    audio.resume()
    chime()
  }
  label($('#sound'), audio ? '静音' : '打开声音', audio ? 'speaker' : 'mute')
}
seek.oninput = () => {
  elapsed = seek.valueAsNumber
  silence()
  progress()
}
seek.onchange = chime

const presets = [25, 45, 5, 15]
let minutes = 25, remaining = 1500, running = true
function updateTimer() {
  const seconds = Math.ceil(remaining)
  const ready = !running && seconds === minutes * 60
  for (const digits of all('.digits')) digits.textContent = clock(seconds).padStart(5, '0')
  $('.dial').style.setProperty('--fill', `${Math.max(0, 100 - 100 * remaining / (minutes * 60))}%`)
  $('#phase').textContent = !seconds ? '计时结束' : running ? '正在倒计时' : ready ? '倒计时' : '已暂停'
  $('#run').textContent = running ? '暂停' : ready || !seconds ? '开始' : '继续'
  $('#reset').disabled = ready
  $('#preset').textContent = `${minutes} 分钟`
}
$('#run').onclick = () => {
  if (!remaining) remaining = minutes * 60
  running = !running
  updateTimer()
}
$('#reset').onclick = $('#preset').onclick = event => {
  if (event.currentTarget.id === 'preset') minutes = presets[(presets.indexOf(minutes) + 1) % presets.length]
  running = false
  remaining = minutes * 60
  updateTimer()
}
$('#add').onclick = () => {
  remaining += 60
  updateTimer()
}

// 切换示例城市只读取本地预报，不请求访客的位置。
const cities = [
  ['杭州', '多云', [23, 23, 24, 25, 24, 23], ['cloudy', 'cloudy', 'sunny', 'sunny', 'cloudy', 'cloudy']],
  ['成都', '小雨', [18, 18, 19, 20, 21, 21], ['rain', 'rain', 'rain', 'cloudy', 'cloudy', 'cloudy']],
  ['大理', '晴', [20, 21, 22, 22, 23, 22], ['sunny', 'sunny', 'cloudy', 'sunny', 'sunny', 'sunny']],
]
function forecast(index) {
  const [city, condition, degrees, icons] = cities[index]
  $('#forecast').dataset.city = index
  $('#place').textContent = `${city}  ${degrees[0]}°`
  $('#condition').textContent = `${condition} · 逐时预报示例`
  $('#forecast .identity use').setAttribute('href', `#${icons[0]}`)
  $('#hours').innerHTML = degrees.map((value, i) =>
    `<span><small>${i + 10}:00</small><svg><use href="#${icons[i]}"/></svg>${value}°</span>`).join('')
}
$('#switch').onclick = () => forecast((Number($('#forecast').dataset.city) + 1) % cities.length)
forecast(0)

// 读数以实际经过的时间为准，后台页停止刷新，返回时补齐时间差。
let last = performance.now(), interval
function tick() {
  const now = performance.now()
  const delta = (now - last) / 1000
  last = now
  if (playing) {
    elapsed += delta
    if (elapsed >= seek.max) changeTrack(1)
    else { progress(); chime() }
  }
  if (running) {
    remaining = Math.max(0, remaining - delta)
    running = remaining > 0
    updateTimer()
  }
}
document.onvisibilitychange = () => {
  clearInterval(interval)
  if (document.hidden) { silence(); return }
  tick()
  interval = setInterval(tick, 1000)
}
document.onvisibilitychange()

const area = $('.playground')
const units = [$('#track'), $('#clock')]
const canvas = area.querySelector('canvas')
const ctx = canvas.getContext('2d')
const position = [0, 0, 0, 0, 0]
const move = spring(position, draw)
let widths, radius, pixels, scale, dock, drag, demo
let joined = true, linked = true, front = 1

// 两条水平胶囊的净距等于两条中轴线段的最短距离减去直径。
function gap(x, y, u, v) {
  const dx = Math.max(0, Math.abs(x - u) - (widths[0] + widths[1]) / 2 + 2 * radius)
  return Math.hypot(dx, y - v) - 2 * radius
}

function draw(x, y, u, v, overlap) {
  units[0].style.left = `${x}px`
  units[0].style.top = `${y}px`
  units[1].style.left = `${u}px`
  units[1].style.top = `${v}px`
  // 拖过另一个单元时淡出底下的内容，避免两组读数叠在一起。
  const spacing = gap(x, y, u, v)
  units[1 - front].style.opacity = Math.max(0, Math.min(1, 1 + spacing / radius))
  const g = spacing - 2 * overlap
  // 拖出时留出比吸附更长的液桥，避免临界处来回闪烁。
  const dip = radius / 17
  linked = g < (linked ? 12 : 6.5) * dip
  const k = linked && !still ? 24 * dip * Math.max(0, Math.min(1, (g / dip + 24) / 16)) : 0
  const a = widths[0] / 2 - radius, b = widths[1] / 2 - radius
  const left = Math.max(0, Math.floor((Math.min(x - a, u - b) - radius - k) * scale))
  const right = Math.min(canvas.width, Math.ceil((Math.max(x + a, u + b) + radius + k) * scale))
  const top = Math.max(0, Math.floor((Math.min(y, v) - radius - k) * scale))
  const bottom = Math.min(canvas.height, Math.ceil((Math.max(y, v) + radius + k) * scale))
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  // 仅填两条胶囊包围盒内的黑色覆盖率。融合时把内侧端盖移至同一点，消除接缝。
  for (let j = top; j < bottom; j++) {
    const dy = ((j + .5) / scale - y) ** 2, dv = ((j + .5) / scale - v) ** 2
    for (let i = left; i < right; i++) {
      const px = (i + .5) / scale
      const dx = Math.max(0, x - a - px, px - x - a - overlap)
      const du = Math.max(0, u - b - overlap - px, px - u - b)
      const d1 = Math.sqrt(dx * dx + dy), d2 = Math.sqrt(du * du + dv)
      const h = k ? Math.max(0, 1 - Math.abs(d1 - d2) / k) : 0
      const distance = Math.min(d1, d2) - k * h * h / 4 - radius
      pixels.data[(j * canvas.width + i) * 4 + 3] = (.5 - distance * scale) * 255
    }
  }
  ctx.putImageData(pixels, 0, 0, left, top, right - left, bottom - top)
}

function fused() {
  const center = area.clientWidth / 2
  return [center - widths[1] / 2, dock, center + widths[0] / 2, dock, radius]
}
function place(index, x, y) {
  const half = widths[index] / 2 + 8
  const cx = Math.max(half, Math.min(area.clientWidth - half, x))
  const cy = Math.max(radius + 8, Math.min(area.clientHeight - radius - 50, y))
  const center = area.clientWidth / 2
  return index ? [center, dock, cx, cy, 0] : [cx, cy, center, dock, 0]
}
function settle(target) {
  joined = !target
  move(target || fused(), joined ? .36 : .46, joined ? .86 : .74)
  $('#separate').textContent = joined ? '试试分离' : '重新融合'
  label(units[0], joined ? '分离正在播放' : '融合正在播放')
  label(units[1], joined ? '分离计时器' : '融合计时器')
}
function stopDemo() {
  clearTimeout(demo)
  reveal.disconnect()
}
function toggle(index) {
  stopDemo()
  if (!joined) { settle(); return }
  const end = place(index, area.clientWidth * (index ? .71 : .29), area.clientHeight * .68)
  if (still) { settle(end); return }
  // 分步放慢撕出的瞬间，便于观察液桥。用户操作随时可接管。
  settle(place(index, position[index * 2], dock + radius * 2.42))
  demo = setTimeout(() => settle(end), 480)
}
$('#separate').onclick = () => toggle(1)

for (const [index, button] of units.entries()) {
  let dragged = false
  button.onpointerdown = event => {
    if (event.button !== 0 || drag) return
    stopDemo()
    front = index
    button.style.opacity = 1
    button.setPointerCapture(event.pointerId)
    dragged = false
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, start: position.slice() }
  }
  button.onpointermove = event => {
    if (drag?.id !== event.pointerId) return
    const dx = event.clientX - drag.x, dy = event.clientY - drag.y
    if (!dragged && Math.hypot(dx, dy) < 4) return
    dragged = true
    drag.target = place(index, drag.start[index * 2] + dx, drag.start[index * 2 + 1] + dy)
    move(drag.target, .1, 1)
  }
  button.onlostpointercapture = event => {
    if (drag?.id !== event.pointerId) return
    // 用松手位置判定，避免快速甩动时弹簧仍在原胶囊内。
    if (dragged) settle(gap(...drag.target) < radius * .89 ? null : drag.target)
    drag = null
  }
  button.onclick = event => {
    if (!dragged || !event.detail) toggle(index)
  }
}
area.onkeydown = event => {
  if (event.key === 'Escape') {
    stopDemo()
    drag = null
    settle()
  }
}
new ResizeObserver(() => {
  clearTimeout(demo)
  drag = null
  widths = units.map(el => el.offsetWidth)
  radius = units[0].offsetHeight / 2
  scale = Math.min(devicePixelRatio, 2)
  canvas.width = Math.round(area.clientWidth * scale)
  canvas.height = Math.round(area.clientHeight * scale)
  pixels = ctx.createImageData(canvas.width, canvas.height)
  dock = area.clientHeight * .34
  Object.assign(position, fused())
  settle()
}).observe(area)
const reveal = new IntersectionObserver(([entry]) => {
  if (entry.intersectionRatio < .55) return
  if (!still) toggle(1)
}, { threshold: .55 })
reveal.observe(area)

function motion(value) {
  still = value
  document.documentElement.classList.toggle('still', still)
  document.documentElement.classList.toggle('motion', !still)
  label($('#motion'), still ? '开启动效' : '暂停动效', still ? 'play' : 'pause')
  if (pixels) {
    stopDemo()
    settle()
  }
}
motion(still)
reduced.onchange = () => motion(reduced.matches)
$('#motion').onclick = () => motion(!still)
