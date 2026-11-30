/** Прокрутить контейнер так, чтобы el оказался по центру.
 *  Не scrollIntoView: тот двигает и все предки, включая экран плеера с overflow: hidden. */
export function centerIn(container: HTMLElement | null, el: Element | null | undefined, smooth = false) {
  if (!container || !(el instanceof HTMLElement)) return
  const top = el.getBoundingClientRect().top - container.getBoundingClientRect().top + container.scrollTop
  container.scrollTo({ top: top - container.clientHeight / 2 + el.offsetHeight / 2, behavior: smooth ? 'smooth' : 'auto' })
}
