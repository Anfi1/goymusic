import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { isMixesUnavailableError, resolveAutoMode } from './sourceMode.ts'

describe('resolveAutoMode', () => {
  it('switches to yandex when signing in to Yandex from LoginView without Google auth', () => {
    assert.equal(
      resolveAutoMode({ auth: 'out', prevAuth: 'out', hasYandex: true, prevHasYandex: false, mode: 'youtube' }),
      'yandex',
    )
  })

  it('switches to yandex when signing in to Yandex from guest Account sheet or Settings', () => {
    assert.equal(
      resolveAutoMode({ auth: 'guest', prevAuth: 'guest', hasYandex: true, prevHasYandex: false, mode: 'youtube' }),
      'yandex',
    )
  })

  it('keeps youtube mode when already signed in to Google and linking Yandex', () => {
    assert.equal(
      resolveAutoMode({ auth: 'in', prevAuth: 'in', hasYandex: true, prevHasYandex: false, mode: 'youtube' }),
      null,
    )
  })

  it('recovers yandex mode on startup for Yandex-only accounts stuck on youtube', () => {
    assert.equal(
      resolveAutoMode({ auth: 'out', prevAuth: 'loading', hasYandex: true, prevHasYandex: true, mode: 'youtube' }),
      'yandex',
    )
  })

  it('does not override manual switch to youtube during an active Yandex-only session', () => {
    assert.equal(
      resolveAutoMode({ auth: 'out', prevAuth: 'out', hasYandex: true, prevHasYandex: true, mode: 'youtube' }),
      null,
    )
  })

  it('falls back to youtube when Yandex token is cleared', () => {
    assert.equal(
      resolveAutoMode({ auth: 'guest', prevAuth: 'guest', hasYandex: false, prevHasYandex: true, mode: 'yandex' }),
      'youtube',
    )
    assert.equal(
      resolveAutoMode({ auth: 'guest', prevAuth: 'guest', hasYandex: false, prevHasYandex: true, mode: 'youtube' }),
      null,
    )
  })

  it('does nothing while auth is still loading', () => {
    assert.equal(
      resolveAutoMode({ auth: 'loading', prevAuth: 'loading', hasYandex: true, prevHasYandex: false, mode: 'youtube' }),
      null,
    )
  })
})

describe('isMixesUnavailableError', () => {
  it('detects 401, 403, 500 browse errors and youtubei sign-in errors', () => {
    assert.equal(
      isMixesUnavailableError(new Error('Request to https://www.youtube.com/youtubei/v1/browse?prettyPrint=false&alt=json failed with status code 500')),
      true,
    )
    assert.equal(
      isMixesUnavailableError(new Error('Request to https://www.youtube.com/youtubei/v1/browse?prettyPrint=false&alt=json failed with status code 401')),
      true,
    )
    assert.equal(
      isMixesUnavailableError(new Error('You must be signed in to perform this operation.')),
      true,
    )
  })

  it('does not swallow timeouts or network failures', () => {
    assert.equal(isMixesUnavailableError(new Error('Request timed out after 20000ms')), false)
    assert.equal(isMixesUnavailableError(new Error('Unable to resolve host')), false)
  })
})
