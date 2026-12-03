import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  decideVertical,
  findTouch,
  lockHorizontal,
  shouldArmPlayerCloseDrag,
} from './gestures.ts'

describe('findTouch', () => {
  it('matches touch strictly by identifier and ignores other fingers', () => {
    const list = [
      { identifier: 2, clientX: 10, clientY: 20 },
      { identifier: 7, clientX: 80, clientY: 90 },
    ]
    assert.deepEqual(findTouch(list, 7), list[1])
    assert.equal(findTouch(list, 1), undefined)
  })
})

describe('directional lock between vertical drag and horizontal cover swipe', () => {
  it('stays undecided within 8px slop', () => {
    const v = { x: 100, y: 200, active: null as boolean | null, owned: false }
    const h = { x: 100, y: 200, h: null as boolean | null }
    let ownsCalls = 0
    decideVertical(v, { clientX: 104, clientY: 206 }, () => { ownsCalls++; return true })
    lockHorizontal(h, { clientX: 104, clientY: 206 })
    assert.equal(v.active, null)
    assert.equal(v.owned, false)
    assert.equal(h.h, null)
    assert.equal(ownsCalls, 0)
  })

  it('locks downward swipe to vertical close drag and keeps ownership if finger reverses upward', () => {
    const v = { x: 100, y: 200, active: null as boolean | null, owned: false }
    const h = { x: 100, y: 200, h: null as boolean | null }
    let armed = true
    const owns = (dy: number) => {
      armed &&= dy > 0
      return armed
    }

    const dy1 = decideVertical(v, { clientX: 103, clientY: 215 }, owns)
    lockHorizontal(h, { clientX: 103, clientY: 215 })
    assert.equal(dy1, 15)
    assert.equal(v.active, true)
    assert.equal(v.owned, true)
    assert.equal(h.h, false)
    assert.equal(armed, true)

    // Reversing upward in the same touch keeps browser scroll suppressed
    const dy2 = decideVertical(v, { clientX: 103, clientY: 160 }, owns)
    assert.equal(dy2, -40)
    assert.equal(v.active, true)
    assert.equal(v.owned, true)
    assert.equal(armed, true)
  })

  it('disarms close drag on upward swipe so Queue scroll never collides with dragMorph on reversal', () => {
    const v = { x: 100, y: 300, active: null as boolean | null, owned: false }
    const h = { x: 100, y: 300, h: null as boolean | null }
    let armed = true
    const owns = (dy: number) => {
      armed &&= dy > 0
      return armed
    }

    const dy1 = decideVertical(v, { clientX: 102, clientY: 285 }, owns)
    lockHorizontal(h, { clientX: 102, clientY: 285 })
    assert.equal(dy1, -15)
    assert.equal(v.active, true)
    assert.equal(v.owned, false)
    assert.equal(h.h, false)
    assert.equal(armed, false)

    // Pulling back down in the same touch stays disarmed
    const dy2 = decideVertical(v, { clientX: 102, clientY: 360 }, owns)
    assert.equal(dy2, 60)
    assert.equal(v.owned, false)
    assert.equal(armed, false)
  })

  it('locks horizontal cover/chip swipe without activating vertical drag', () => {
    const v = { x: 100, y: 200, active: null as boolean | null, owned: false }
    const h = { x: 100, y: 200, h: null as boolean | null }
    let ownsCalls = 0

    const dx = lockHorizontal(h, { clientX: 120, clientY: 205 })
    decideVertical(v, { clientX: 120, clientY: 205 }, () => { ownsCalls++; return true })
    assert.equal(dx, 20)
    assert.equal(h.h, true)
    assert.equal(v.active, false)
    assert.equal(v.owned, false)
    assert.equal(ownsCalls, 0)
  })

  it('activates neither lock on exact 45-degree movement', () => {
    const v = { x: 100, y: 200, active: null as boolean | null, owned: false }
    const h = { x: 100, y: 200, h: null as boolean | null }
    decideVertical(v, { clientX: 110, clientY: 210 }, () => true)
    lockHorizontal(h, { clientX: 110, clientY: 210 })
    assert.equal(v.active, false)
    assert.equal(v.owned, false)
    assert.equal(h.h, false)
  })
})

describe('shouldArmPlayerCloseDrag', () => {
  const base = {
    open: true,
    closing: false,
    inQueue: false,
    scrollerScrollTop: 0,
    insideContainer: true,
    blockedTarget: false,
    innerScrollTop: 0,
  }

  it('arms across normal player areas at top of scroll (including sub-pixel scrollTop < 1)', () => {
    assert.equal(shouldArmPlayerCloseDrag(base), true)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, scrollerScrollTop: 0.4, innerScrollTop: 0.9 }), true)
  })

  it('refuses to arm when closed, closing, or inside Queue', () => {
    assert.equal(shouldArmPlayerCloseDrag({ ...base, open: false }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, closing: true }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, inQueue: true }), false)
  })

  it('refuses to arm when scroller or inner lyrics/comments panel is scrolled past 1px', () => {
    assert.equal(shouldArmPlayerCloseDrag({ ...base, scrollerScrollTop: 1 }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, scrollerScrollTop: 48 }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, innerScrollTop: 1 }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, innerScrollTop: 120 }), false)
  })

  it('refuses to arm on React portal events and range/slider inputs', () => {
    assert.equal(shouldArmPlayerCloseDrag({ ...base, insideContainer: false }), false)
    assert.equal(shouldArmPlayerCloseDrag({ ...base, blockedTarget: true }), false)
  })
})
