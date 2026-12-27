import { useEffect, useRef, useState } from 'react'

export function useInstanceMenu(selectedId?: string) {
  const [menuId, setMenuId] = useState<string | null>(null)
  const activeMenu = useRef<HTMLDetailsElement>(null)
  useEffect(() => { setMenuId(null) }, [selectedId])
  useEffect(() => {
    if (!menuId) return
    const close = () => setMenuId(null)
    const dismissOutside = (event: Event) => {
      if (!activeMenu.current?.contains(event.target as Node)) close()
    }
    document.addEventListener('pointerdown', dismissOutside, true)
    document.addEventListener('focusin', dismissOutside, true)
    window.addEventListener('blur', close)
    return () => {
      document.removeEventListener('pointerdown', dismissOutside, true)
      document.removeEventListener('focusin', dismissOutside, true)
      window.removeEventListener('blur', close)
    }
  }, [menuId])

  return { menuId, setMenuId, activeMenu }
}
