// Tests for the read-only config snapshot exposed via `shell.config()`.
//
// Mirrors tests/python/test_config.py. Run with `npm test`.
//
// The snapshot lets an embedder introspect a constructed shell without having
// held onto the config object. Its key guarantee: it never leaks secret
// values — only the source of a credential (literal vs env-var name).

import { test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

import { Shell } from '../../index.js'

async function makeHostDir() {
  return fs.mkdtemp(path.join(os.tmpdir(), 'strands-shell-config-test-'))
}

test('default shell reports default config', async () => {
  const cfg = await (await Shell.create()).config()
  assert.deepEqual(cfg.binds, [])
  assert.deepEqual(cfg.credentials, [])
  assert.deepEqual(cfg.allowedUrls, [])
  assert.deepEqual(cfg.network, { access: 'public', allowedUrls: [] })
  assert.deepEqual(cfg.env, {})
  assert.equal(cfg.umask, 0o022)
  // The builder defaults to a 30s per-command timeout; the snapshot reports
  // the real effective value.
  assert.equal(cfg.timeout, 30)
  assert.equal(cfg.limits.maxDepth, 64)
  assert.equal(cfg.limits.maxOutput, 1 << 20)
  assert.equal(cfg.limits.maxFds, 128)
  assert.equal(cfg.limits.maxBgJobs, 8)
  assert.equal(cfg.limits.maxPipeline, 16)
  assert.equal(cfg.limits.maxInput, 1 << 20)
  assert.equal(cfg.limits.maxFileSize, 10 << 20)
  assert.equal(cfg.limits.maxInodes, 10000)
})

test('config reports binds', async () => {
  const hostDir = await makeHostDir()
  try {
    const shell = await Shell.create({
      binds: [
        { source: hostDir, destination: '/work', mode: 'direct', readonly: true },
        { source: hostDir, destination: '/copy', mode: 'copy' },
      ],
    })
    const cfg = await shell.config()
    assert.equal(cfg.binds.length, 2)
    assert.equal(cfg.binds[0].source, hostDir)
    assert.equal(cfg.binds[0].destination, '/work')
    assert.equal(cfg.binds[0].mode, 'direct')
    assert.equal(cfg.binds[0].readonly, true)
    assert.equal(cfg.binds[1].mode, 'copy')
    assert.equal(cfg.binds[1].readonly, false)
  } finally {
    await fs.rm(hostDir, { recursive: true, force: true })
  }
})

test('config reports allowedUrls, env, umask, timeout', async () => {
  const shell = await Shell.create({
    allowedUrls: ['https://api.example.com/', 'https://api.openai.com/'],
    env: { PROJECT: 'demo', STAGE: 'prod' },
    umask: 0o027,
    timeout: 12.5,
  })
  const cfg = await shell.config()
  assert.deepEqual(cfg.allowedUrls, ['https://api.example.com/', 'https://api.openai.com/'])
  assert.deepEqual(cfg.env, { PROJECT: 'demo', STAGE: 'prod' })
  assert.equal(cfg.umask, 0o027)
  assert.equal(cfg.timeout, 12.5)
})

test('config reports overridden limits', async () => {
  const shell = await Shell.create({ limits: { maxOutput: 2048, maxInodes: 500 } })
  const cfg = await shell.config()
  assert.equal(cfg.limits.maxOutput, 2048)
  assert.equal(cfg.limits.maxInodes, 500)
})

test('config credentials never leak literal token', async () => {
  const shell = await Shell.create({
    credentials: [{ url: 'https://api.example.com/*', token: 'sk-super-secret' }],
  })
  const cfg = await shell.config()
  const cred = cfg.credentials[0]
  assert.equal(cred.url, 'https://api.example.com/*')
  assert.equal(cred.kind, 'bearer')
  assert.equal(cred.fromLiteral, true)
  assert.equal(cred.envVar, null)
  assert.ok(!JSON.stringify(cfg).includes('sk-super-secret'))
})

test('config credentials report env var name not value', async () => {
  process.env.STRANDS_SHELL_TEST_TOKEN = 'value-must-not-leak'
  try {
    const shell = await Shell.create({
      credentials: [{ url: 'https://api.openai.com/*', envVar: 'STRANDS_SHELL_TEST_TOKEN' }],
    })
    const cfg = await shell.config()
    const cred = cfg.credentials[0]
    assert.equal(cred.envVar, 'STRANDS_SHELL_TEST_TOKEN')
    assert.equal(cred.fromLiteral, false)
    assert.ok(!JSON.stringify(cfg).includes('value-must-not-leak'))
  } finally {
    delete process.env.STRANDS_SHELL_TEST_TOKEN
  }
})

test('config snapshot is deep-frozen', async () => {
  const shell = await Shell.create({
    binds: [{ source: os.tmpdir(), destination: '/work', mode: 'direct' }],
  })
  const cfg = await shell.config()
  assert.ok(Object.isFrozen(cfg))
  assert.ok(Object.isFrozen(cfg.binds))
  assert.ok(Object.isFrozen(cfg.binds[0]))
  assert.ok(Object.isFrozen(cfg.limits))
  assert.throws(() => {
    'use strict'
    cfg.umask = 0
  })
})

test('config is a snapshot, not a live view', async () => {
  // A fresh snapshot is taken on each call; mutating the shell after the first
  // call must not retroactively change the already-returned object.
  const shell = await Shell.create({ env: { A: '1' } })
  const cfg = await shell.config()
  await shell.setEnv('A', '2')
  assert.equal(cfg.env.A, '1')
})

test('config reports network', async () => {
  const shell = await Shell.create({
    network: { access: 'deny', allowedUrls: ['https://api.example.com/'] },
  })
  const cfg = await shell.config()
  assert.deepEqual(cfg.network, { access: 'deny', allowedUrls: ['https://api.example.com/'] })
  assert.deepEqual(cfg.allowedUrls, ['https://api.example.com/'])
  assert.ok(Object.isFrozen(cfg.network) && Object.isFrozen(cfg.network.allowedUrls))
})

test('config network can build another shell', async () => {
  const first = await (await Shell.create({ network: { access: 'deny', allowedUrls: ['https://api.example.com/'] } })).config()
  const second = await (await Shell.create({ network: first.network })).config()
  assert.deepEqual(second.network, first.network)
})

test('allowedUrls option is public plus the list', async () => {
  const cfg = await (await Shell.create({ allowedUrls: ['https://api.example.com/'] })).config()
  assert.deepEqual(cfg.network, { access: 'public', allowedUrls: ['https://api.example.com/'] })
})

test('network rejects unknown access', async () => {
  await assert.rejects(Shell.create({ network: { access: 'open' } }), /network.access must be/)
})

test("network access 'all' rejects allowedUrls", async () => {
  await assert.rejects(
    Shell.create({ network: { access: 'all', allowedUrls: ['https://api.example.com/'] } }),
    /remove allowedUrls/,
  )
})

test('network and allowedUrls together are rejected', async () => {
  await assert.rejects(
    Shell.create({ network: { access: 'deny' }, allowedUrls: ['https://api.example.com/'] }),
    /not as a separate option/,
  )
})

test('network wins over configFile', async () => {
  const hostDir = await makeHostDir()
  try {
    const configPath = path.join(hostDir, 'shell.toml')
    await fs.writeFile(configPath, '[network]\naccess = "deny"\n')
    assert.equal((await (await Shell.create({ configFile: configPath })).config()).network.access, 'deny')
    const shell = await Shell.create({ configFile: configPath, network: { access: 'all' } })
    assert.equal((await shell.config()).network.access, 'all')
  } finally {
    await fs.rm(hostDir, { recursive: true, force: true })
  }
})

test("network access 'deny' refuses curl", async () => {
  const shell = await Shell.create({ network: { access: 'deny' } })
  const out = await shell.run('curl -sS https://example.com/')
  assert.equal(out.status, 1)
  assert.match(out.stderr, /network access is disabled/)
})

test('network without access keeps the configFile level', async () => {
  const hostDir = await makeHostDir()
  try {
    const configPath = path.join(hostDir, 'shell.toml')
    await fs.writeFile(configPath, '[network]\naccess = "deny"\nallowed_urls = ["https://a.example/"]\n')
    const shell = await Shell.create({ configFile: configPath, network: { allowedUrls: ['https://b.example/'] } })
    assert.deepEqual((await shell.config()).network, {
      access: 'deny',
      allowedUrls: ['https://a.example/', 'https://b.example/'],
    })
    const out = await shell.run('curl -sS https://example.com/')
    assert.equal(out.status, 1)
    assert.match(out.stderr, /is not in allowed_urls/)
    const empty = await Shell.create({ configFile: configPath, network: {} })
    assert.equal((await empty.config()).network.access, 'deny')
  } finally {
    await fs.rm(hostDir, { recursive: true, force: true })
  }
})

test('malformed network values are rejected', async () => {
  for (const network of [false, null, 'deny', ['deny'], { acess: 'deny' }, { mode: 'deny' }, { allowedUrls: 'https://x/' }, { access: null }, { access: 'open' }]) {
    await assert.rejects(Shell.create({ network }), TypeError, JSON.stringify(network))
  }
})
