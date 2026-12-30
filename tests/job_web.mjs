// Optional browser integration test. See docs/examples/job_app/WEB_TEST.md.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { test } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'

const example = resolve('docs/examples/job_app')
const compiler = resolve(process.env.GALE_BIN || 'target/debug')
const deps = resolve(process.env.GUI_MODULES || '../wisp/gui/node_modules')
const chrome = process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'

function build(dir) {
  const file = name => join(dir, name)
  const write = (name, text) => writeFileSync(file(name), text)
  const run = (tool, ...args) => execFileSync(tool, args, {
    cwd: dir, stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, NODE_ENV: 'production' },
  })
  const galec = join(compiler, 'galec')
  const glc = join(compiler, 'glc')
  for (const name of readdirSync(example)) {
    if (name === 'App.tsx' || (name.endsWith('.gl') && !['bindings.gl', 'site.gl'].includes(name))) {
      cpSync(join(example, name), file(name))
    }
  }
  write('client.ts', run(galec, 'run', 'client.gl'))
  // Isolate even implicit tooling caches from the supplied dependency tree.
  cpSync(deps, file('node_modules'), { recursive: true, verbatimSymlinks: true })
  write('index.html', '<!doctype html><div id="app"></div><script type="module" src="/main.tsx"></script>')
  write('main.tsx', `import { createRoot } from 'react-dom/client'
import App from './App'
createRoot(document.getElementById('app')!).render(<App />)`)
  write('tsconfig.json', JSON.stringify({ compilerOptions: {
    target: 'ES2022', module: 'ESNext', moduleResolution: 'Bundler', jsx: 'react-jsx', strict: true,
  }}))
  execFileSync(process.execPath, ['node_modules/typescript/bin/tsc', '--noEmit'], { cwd: dir, stdio: 'inherit' })
  console.log(run(process.execPath, 'node_modules/vite/bin/vite.js', 'build').toString())
  run(glc, 'embed', 'dist', 'site.gl')
  run(galec, 'build', 'web.gl', '--release', '-o', 'reports')
  return file('reports')
}

// Chrome DevTools Protocol over private pipes, no debugging port or driver.
function protocol(browser, watches) {
  let buffer = '', id = 0
  const pending = new Map()
  browser.stdio[4].setEncoding('utf8').on('data', chunk => {
    buffer += chunk
    const frames = buffer.split('\0')
    buffer = frames.pop()
    for (const frame of frames) {
      const message = JSON.parse(frame)
      if (message.method === 'Network.responseReceived') {
        const { url, status, mimeType } = message.params.response
        if (url.endsWith('/rpc/jobs.watch')) watches.push([status, mimeType])
      }
      pending.get(message.id)?.(message)
      pending.delete(message.id)
    }
  })
  return async (method, params = {}, sessionId) => {
    const response = new Promise(resolve => pending.set(++id, resolve))
    browser.stdio[3].write(JSON.stringify({ method, params, sessionId, id }) + '\0')
    const { result, error } = await response
    assert.ifError(error)
    return result
  }
}

// Executed inside the page. Drive the real React handlers, not HTTP fixtures.
async function exercise() {
  const text = () => document.body.innerText
  const wait = async predicate => {
    const deadline = Date.now() + 12000
    while (!predicate()) {
      if (Date.now() > deadline) throw Error(`Waiting for ${predicate}: ${text()}`)
      await new Promise(resolve => setTimeout(resolve, 50))
    }
  }
  const see = value => wait(() => text().includes(value))
  const findButton = (label, root = document) => {
    const button = [...root.querySelectorAll('button')].find(b => b.innerText === label)
    if (!button) throw Error(`Missing ${label}: ${text()}`)
    return button
  }
  const click = (label, root) => findButton(label, root).click()
  async function submit(value, label) {
    await see(label)
    const input = findButton(label).form.querySelector('input')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await Promise.resolve()
    click(label)
  }
  const job = id => document.querySelectorAll('article')[id - 1]
  const phase = (id, value) => wait(() => job(id)?.innerText.includes(value))
  await submit('invalid', 'Connect')
  await see('Authentication failed')
  click('Sign out')
  await submit('alice', 'Connect')
  await see('Live')
  await submit('Summary', 'Start report')
  await see('#1 Summary')
  await submit('Details', 'Start report')
  await phase(1, 'waiting')
  await phase(2, 'waiting')
  click('Disconnect feed')
  await see('Offline')
  click('Trust remaining pages of #1')
  click('Allow once', job(2))
  await new Promise(resolve => setTimeout(resolve, 4500))
  if (!job(1).innerText.includes('waiting')) throw Error('Feed still updating')
  click('Reconnect')
  await phase(1, 'done · 3/3')
  await phase(2, 'waiting · 1/3')
  click('Deny and end', job(2))
  await phase(2, 'page #1: done')
  await phase(2, 'page #2: denied')
  await submit('Planning', 'Open session')
  await submit('Draft', 'Run in #1')
  await phase(3, 'Draft · Session #1')
  await submit('Review', 'Run in #1')
  await phase(4, 'coordinator #0: waiting')
  await phase(3, 'Simulate publish for page agent #1?')
  click('Close session #1 and cancel active reports')
  await see('Planning (closed)')
  await phase(3, 'cancelled · 0/3')
  await phase(4, 'cancelled · 0/3')
  await phase(1, 'done · 3/3')
  click('Sign out')
  await submit('bob', 'Connect')
  await see('Live')
  if (job(1) || text().includes('Planning')) throw Error('Alice data visible to Bob')
  await submit('Private', 'Start report')
  await phase(1, 'waiting')
  click('Cancel #1')
  await phase(1, 'cancelled')
}

test('embedded React production build: generated commands + live subscriptions', { timeout: 120000 }, async t => {
  const dir = mkdtempSync(join(tmpdir(), 'job-web-'))
  const children = []
  t.after(async () => {
    for (const child of children.reverse()) {
      if (child.kill()) await once(child, 'close')
    }
    rmSync(dir, { recursive: true, maxRetries: 4 })
  })
  const app = build(dir)
  const probe = createServer().listen(0, '127.0.0.1')
  await once(probe, 'listening')
  const address = `127.0.0.1:${probe.address().port}`
  probe.close()
  const url = `http://${address}/`
  children.push(spawn(app, [], { cwd: dir, stdio: 'inherit', env: {
    ...process.env, JOBS_ADDRESS: address, ALICE_TOKEN: 'alice', BOB_TOKEN: 'bob',
  }}))
  for (let i = 0; i < 100; i++) {
    if (await fetch(url).then(r => r.ok, () => false)) break
    await delay(50)
  }
  assert.equal(await (await fetch(url)).text(), readFileSync(join(dir, 'dist/index.html'), 'utf8'))
  const browser = spawn(chrome, ['--headless', '--log-level=3', '--remote-debugging-pipe', '--no-first-run',
    '--disable-background-networking', `--user-data-dir=${join(dir, 'profile')}`, 'about:blank'],
    { cwd: dir, stdio: ['ignore', 'ignore', 'inherit', 'pipe', 'pipe'] })
  children.push(browser)
  const watches = []
  await once(browser, 'spawn')
  const send = protocol(browser, watches)
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' })
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true })
  await send('Network.enable', {}, sessionId)
  await send('Page.navigate', { url }, sessionId)
  while (true) {
    const { result } = await send('Runtime.evaluate', {
      expression: `document.readyState === 'complete' && location.href === '${url}'`,
    }, sessionId)
    if (result.value) break
    await delay(50)
  }
  const result = await send('Runtime.evaluate', {
    expression: `(${exercise})()`, awaitPromise: true,
  }, sessionId)
  assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description)
  const feed = [200, 'text/event-stream']
  assert.deepEqual(watches, [[401, 'application/json'], feed, feed, feed])
})
