import 'altcha/external'
import 'altcha/altcha.css'
import Worker from 'altcha/workers/pbkdf2?worker'
import {api, on} from './api.js'
$altcha.algorithms.set('PBKDF2/SHA-256', () => new Worker())
const go = () => location.replace('/dashboard'), show = () => document.body.hidden = false, human = document.querySelector('altcha-widget')

// waits for the widget if it's still working
const proof = f => new Promise((ok, no) => {
  let again = true
  if (!isSecureContext) return no(Error('Logging in needs HTTPS, or http://localhost.'))
  const look = () => {
    if (f.altcha?.value) ok(f.altcha.value)
    else if (['error', 'expired'].includes(human.getState())) {
      // it runs out after five minutes; one more go before giving up
      if (again) { again = false; human.verify(); return setTimeout(look, 100) }
      no(Error("The check that you're not a bot didn't finish. Try again."))
    }
    else return setTimeout(look, 100)
  }
  if (!['verifying', 'verified'].includes(human.getState())) human.verify()
  look()
})
// the browser would refuse to submit while the widget is working; we wait for it instead
document.querySelector('#login').noValidate = true
on(document.querySelector('#login'), async f => {
  if (!f.username.value || !f.password.value) throw Error('Enter your username and password.')
  for (let left = 1; ; left--) {
    const altcha = await proof(f)
    try { await api('login', 'POST', {username: f.username.value, password: f.password.value, altcha}); return go() }
    catch (e) {
      // each check works once, and it may have become harder meanwhile
      human.verify()
      if (e.status != 400 || !left) throw e
    }
  }
})
// already logged in? then there's nothing to do here
fetch('/api/state').then(r => r.ok ? go() : show(), show)
