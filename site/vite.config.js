// her art lives in ../art, outside the site root; the server runs on 8080 during development
export default {
  server: {fs: {allow: ['..']}, proxy: {'/api': 'http://localhost:8080'}},
  build: {rolldownOptions: {input: ['index.html', 'login.html', 'dashboard.html']}}
}
