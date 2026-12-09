/**
 * Безопасный разбор ответа /browse для FEmusic_library_landing (начальная страница и continuation).
 * Не использует youtubei.js Library.as(Grid, MusicShelf), который падает с
 * "Expected node of any type Grid, MusicShelf, got ...", когда YouTube добавляет в библиотеку
 * ItemSection, MusicCarouselShelf, Message или другие служебные секции.
 */

export interface ParsedLibraryPage {
  rawItems: any[]
  continuation: string | { endpoint: any } | null
}

function unwrapList(val: any): any[] {
  if (!val) return []
  if (Array.isArray(val)) return val
  if (typeof val === 'object') {
    if (val.is_array && typeof val.array === 'function') return val.array()
    if (val.is_node && typeof val.item === 'function') {
      const item = val.item()
      return item ? [item] : []
    }
  }
  return []
}

function readContinuation(node: any): string | { endpoint: any } | null {
  if (!node || typeof node !== 'object') return null
  if (typeof node.continuation === 'string' && node.continuation) return node.continuation
  if (node.continuation && typeof node.continuation === 'object' && node.continuation.endpoint) {
    return { endpoint: node.continuation.endpoint }
  }
  const list = unwrapList(node.items).length ? unwrapList(node.items) : unwrapList(node.contents)
  for (const child of list) {
    if (child?.type === 'ContinuationItem' && child.endpoint) {
      const token = child.endpoint?.payload?.token
      if (typeof token === 'string' && token) return token
      return { endpoint: child.endpoint }
    }
  }
  return null
}

const CONTAINER_TYPES = new Set([
  'Grid',
  'MusicShelf',
  'MusicCarouselShelf',
  'ItemSection',
  'SectionList',
  'GridContinuation',
  'gridContinuation',
  'MusicShelfContinuation',
  'musicShelfContinuation',
  'SectionListContinuation',
  'sectionListContinuation',
  'ItemSectionContinuation',
  'itemSectionContinuation',
  'AppendContinuationItemsAction',
])

const SKIP_TYPES = new Set([
  'Message',
  'ChipCloud',
  'MusicSideAlignedItem',
  'MusicSortFilterButton',
])

function collectFromContainer(container: any, rawItems: any[], visited: Set<any>): string | { endpoint: any } | null {
  if (!container || typeof container !== 'object' || visited.has(container)) return null
  visited.add(container)

  let continuation = readContinuation(container)
  const itemsList = unwrapList(container.items)
  const children = itemsList.length ? itemsList : unwrapList(container.contents)

  for (const child of children) {
    if (!child || typeof child !== 'object') continue
    if (child.type === 'ContinuationItem') {
      if (!continuation && child.endpoint) {
        const token = child.endpoint?.payload?.token
        continuation = typeof token === 'string' && token ? token : { endpoint: child.endpoint }
      }
      continue
    }
    // Вложенные контейнеры (ItemSection, Grid, MusicShelf, MusicCarouselShelf, SectionList) разворачиваем рекурсивно
    if (CONTAINER_TYPES.has(child.type)) {
      const nestedCont = collectFromContainer(child, rawItems, visited)
      if (!continuation && nestedCont) continuation = nestedCont
      continue
    }
    // Пропускаем служебные баннеры/сообщения/чипы без медиа-элементов
    if (SKIP_TYPES.has(child.type)) {
      continue
    }
    rawItems.push(child)
  }

  return continuation
}

/** Извлекает сырые медиа-узлы и токен следующей страницы из распарсенного ответа /browse библиотеки */
export function parseLibraryBrowseResponse(page: any): ParsedLibraryPage {
  const rawItems: any[] = []
  const visited = new Set<any>()
  let continuation: string | { endpoint: any } | null = null

  if (!page || typeof page !== 'object') {
    return { rawItems, continuation }
  }

  // 1. Continuation-ответ (/browse с continuation)
  if (page.continuation_contents) {
    const c = collectFromContainer(page.continuation_contents, rawItems, visited)
    if (!continuation && c) continuation = c
  }

  // 2. AppendContinuationItemsAction (новый формат продолжения)
  if (Array.isArray(page.on_response_received_actions)) {
    for (const action of page.on_response_received_actions) {
      const c = collectFromContainer(action, rawItems, visited)
      if (!continuation && c) continuation = c
    }
  }

  // 3. Основной ответ: SectionList внутри выбранной вкладки SingleColumnBrowseResults
  const root = typeof page.contents?.item === 'function' ? page.contents.item() : page.contents
  const tabs: any[] = Array.isArray(root?.tabs) ? root.tabs : []
  const selectedTab = tabs.find(t => t?.selected) ?? tabs[0]
  if (selectedTab?.content) {
    const c = collectFromContainer(selectedTab.content, rawItems, visited)
    if (!continuation && c) continuation = c
  }

  // 4. Запасной путь через contents_memo, если структура ответа отличается
  if (rawItems.length === 0 && page.contents_memo && typeof page.contents_memo.get === 'function') {
    for (const typeName of ['Grid', 'MusicShelf', 'MusicCarouselShelf']) {
      const nodes: any[] = page.contents_memo.get(typeName) ?? []
      for (const node of nodes) {
        const c = collectFromContainer(node, rawItems, visited)
        if (!continuation && c) continuation = c
      }
    }
  }

  return { rawItems, continuation }
}
