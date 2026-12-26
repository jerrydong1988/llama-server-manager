import { useEffect, useRef, type KeyboardEvent as ReactKeyboardEvent } from 'react'

// A modal owns keyboard input while the editor and its global shortcuts stay mounted.
export function handleConfigDialogKeyDown(event: ReactKeyboardEvent<HTMLDialogElement>) {
  event.stopPropagation()
  if (event.ctrlKey && ['s', 'k', 'enter'].includes(event.key.toLowerCase())) event.preventDefault()
  if (event.key === 'Escape' && !event.nativeEvent.isComposing) {
    event.preventDefault()
    event.currentTarget.close()
  }
}

export function useConfigSaveShortcut() {
  const saveRef = useRef<() => Promise<void>>(async () => {})

  useEffect(() => {
    const handleSaveShortcut = (event: KeyboardEvent) => {
      if (!event.ctrlKey || (event.key !== 's' && event.key !== 'S') || event.isComposing) return
      event.preventDefault()
      void saveRef.current()
    }

    window.addEventListener('keydown', handleSaveShortcut)
    return () => window.removeEventListener('keydown', handleSaveShortcut)
  }, [])

  return saveRef
}
