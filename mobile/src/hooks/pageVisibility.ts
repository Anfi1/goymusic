import { createContext, useContext } from 'react'

/** Скрыта ли текущая страница в стеке вкладок (StackPage hidden={true}). */
export const PageHiddenContext = createContext(false)

export function usePageHidden(): boolean {
  return useContext(PageHiddenContext)
}
