export async function api(path, method = 'GET', body) {
  let r
  try { r = await fetch('/api/' + path, {method, ...body && {headers: {'content-type': 'application/json'}, body: JSON.stringify(body)}}) }
  catch { throw Error("Can't reach MonGirl. Is it still running?") }
  const j = await r.json().catch(() => ({}))
  if (r.status == 401 && path != 'login') location.replace('/login')
  if (!r.ok) throw Object.assign(Error(j.error || `Something went wrong (${r.status}).`), {status: r.status})
  return j
}

// runs a form or button's work, and says how it went right next to it
export async function run(form, work, done = '') {
  const out = form.querySelector('output'), b = [...form.querySelectorAll('button')]
  out.className = out.value = ''
  b.forEach(x => x.disabled = true)
  try { await work(); out.value = done }
  catch (e) { out.className = 'bad'; out.value = e.message }
  finally { b.forEach(x => x.disabled = false) }
}
export const on = (form, work, done) => form.addEventListener('submit', e => { e.preventDefault(); run(form, () => work(form.elements), done) })
