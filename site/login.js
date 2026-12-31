import {api, on} from './api.js'
const go = () => location.replace('/dashboard')

on(document.querySelector('#login'), async f => { await api('login', 'POST', {username: f.username.value, password: f.password.value}); go() })
// already logged in? then there's nothing to do here
fetch('/api/state').then(r => r.ok ? go() : document.body.hidden = false, () => document.body.hidden = false)
