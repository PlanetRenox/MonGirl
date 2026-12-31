const $ = s => document.querySelector(s), $$ = s => [...document.querySelectorAll(s)]
const show = id => ['front', 'app'].forEach(x => $('#' + x).hidden = x != id)
const el = (tag, props, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e }

async function api(path, method = 'GET', body) {
  let r
  try { r = await fetch('/api/' + path, {method, ...body && {headers: {'content-type': 'application/json'}, body: JSON.stringify(body)}}) }
  catch { throw Error("Can't reach MonGirl. Is it still running?") }
  const j = await r.json().catch(() => ({}))
  if (r.status == 401 && path != 'login') { clearInterval(timer); show('front') }
  if (!r.ok) throw Error(j.error || `Something went wrong (${r.status}).`)
  return j
}

// runs a form or button's work, and says how it went right next to it
async function run(form, work, done = '') {
  const out = form.querySelector('output'), b = [...form.querySelectorAll('button')]
  out.className = out.value = ''
  b.forEach(x => x.disabled = true)
  try { await work(); out.value = done }
  catch (e) { out.className = 'bad'; out.value = e.message }
  finally { b.forEach(x => x.disabled = false) }
}
const on = (form, work, done) => form.addEventListener('submit', e => { e.preventDefault(); run(form, () => work(form.elements), done) })

const ago = t => {
  const s = Math.max(0, Date.now() / 1e3 - t)
  for (const [n, u] of [[86400, 'day'], [3600, 'hour'], [60, 'minute']]) if (s >= n) return new Intl.RelativeTimeFormat('en').format(-Math.floor(s / n), u)
  return 'just now'
}
const short = a => a.slice(0, 8) + '…' + a.slice(-6)
const row = (main, side, ...buttons) => el('li', {}, el('div', {}, main, el('small', {}, side)), ...buttons)
const button = (text, work) => el('button', {type: 'button', className: 'quiet', textContent: text, onclick: async e => {
  e.target.disabled = true
  try { await work(e.target) } catch (x) { alert(x.message) }
  e.target.disabled = false
}})
const fill = (id, rows, none) => $(id).replaceChildren(...rows.length ? rows : none ? [el('li', {className: 'none'}, none)] : [])

function live({status: s, addresses, payments}) {
  const n = x => x?.toLocaleString('en')
  $('#status').className = s.error ? 'bad' : ''
  $('#status').textContent = s.error ? s.error : !addresses.length ? 'Add an address to start watching.' : !s.checked || !s.height ? 'Connecting to the Monero network…'
    : s.height < s.tip ? `Catching up: block ${n(s.height)} of ${n(s.tip)}` : `Watching. Block ${n(s.height)}, checked ${ago(s.checked)}`
  fill('#payments', payments.map(p => {
    const r = row(el('strong', {}, p.xmr + ' XMR'), `${p.label} · ${ago(p.time)} · block ${n(p.height)}${p.alerts_waiting.length ? ' · alert still sending' : ''}`, button('Copy ID', async b => { await navigator.clipboard.writeText(p.tx); b.textContent = 'Copied' }))
    if (p.warning) r.firstChild.append(el('small', {className: 'bad'}, p.warning))
    return r
  }), 'No payments yet.')
  fill('#addresses', addresses.map(a => row(el('strong', {}, a.label), `${short(a.address)}${a.since ? ` · since block ${n(a.since)}` : ''}`,
    button('Rename', async () => { const label = prompt('New name', a.label); if (label) { await api('addresses/' + a.id, 'PATCH', {label}); await load() } }),
    button('Remove', async () => { if (confirm(`Stop watching ${a.label}? Its payment history here goes too.`)) { await api('addresses/' + a.id, 'DELETE'); await load() } }))))
  fill('#nodes', s.nodes.map(x => el('li', {className: x.error ? 'bad' : ''}, `${x.url.replace(/^https?:\/\//, '')}: ${x.error || 'block ' + n(x.height)}`)))
}
function settings(s) {
  for (const f of $$('[data-channel]')) {
    const c = s[f.dataset.channel]
    // open what's set up, fold what isn't
    if (f.classList.toggle('on', !!c)) f.querySelector('details').open = true
    for (const i of f.querySelectorAll('input')) i.value = c?.[i.name] ?? ''
    for (const b of f.querySelectorAll('[data-do]')) b.hidden = !c
  }
  const f = $('#checking').elements
  if (![...f.interval.options].some(o => o.value == s.interval)) f.interval.add(new Option(s.interval + ' seconds', s.interval))
  f.interval.value = s.interval
  f.details.checked = s.details
  f.nodes.value = s.nodes.join('\n')
}
const load = async () => live(await api('state'))
const keys = async () => fill('#keys', (await api('keys')).map(k => row(el('strong', {}, k.name), `${k.write ? 'Can make changes' : 'Read-only'} · ${k.used ? 'used ' + ago(k.used) : 'never used'}`,
  button('Delete', async () => { if (confirm(`Delete ${k.name}? Anything using it stops working.`)) { await api('keys/' + k.id, 'DELETE'); await keys() } }))))

let timer
async function open() {
  const s = await api('state')
  live(s); settings(s.settings); await keys(); show('app')
  clearInterval(timer)
  timer = setInterval(() => document.hidden || load().catch(() => {}), 10000)
}

on($('#login'), async f => { await api('login', 'POST', {username: f.username.value, password: f.password.value}); f.password.value = ''; await open() })
$('#logout').onclick = async () => { await api('logout', 'POST').catch(() => {}); location.reload() }
on($('#add'), async f => {
  await api('addresses', 'POST', {label: f.label.value, address: f.address.value, view_key: f.view_key.value})
  $('#add').reset(); await load()
}, 'Watching from now on.')
for (const f of $$('[data-channel]')) {
  const c = f.dataset.channel, patch = async v => settings(await api('settings', 'PATCH', {[c]: v}))
  on(f, () => patch(Object.fromEntries([...f.querySelectorAll('input')].map(i => [i.name, i.value]))), 'Saved.')
  f.querySelector('[data-do=test]').onclick = () => run(f, () => api('test/' + c, 'POST'), 'Sent. Check that it arrived.')
  f.querySelector('[data-do=off]').onclick = () => run(f, () => patch(null), 'Turned off.')
}
on($('#checking'), async f => { settings(await api('settings', 'PATCH', {interval: +f.interval.value, details: f.details.checked, nodes: f.nodes.value.split('\n').filter(n => n.trim())})) }, 'Saved.')
on($('#newkey'), async f => {
  const k = await api('keys', 'POST', {name: f.name.value, write: f.write.checked}), box = $('#fresh')
  box.querySelector('code').textContent = k.key
  box.hidden = false
  const text = {key: k.key, ai: `You can ${k.write ? 'read and change' : 'read'} my MonGirl, which watches my Monero addresses for incoming payments.\nHow the API works: ${location.origin}/api.md\nSend this header with every request: Authorization: Bearer ${k.key}`}
  for (const b of box.querySelectorAll('[data-copy]')) b.onclick = async () => { await navigator.clipboard.writeText(text[b.dataset.copy]); b.textContent = 'Copied' }
  $('#newkey').reset(); await keys()
})
open().catch(() => show('front'))
