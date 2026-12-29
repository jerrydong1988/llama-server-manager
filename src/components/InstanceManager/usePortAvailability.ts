import { validPort } from '../../port'
import { useEffect, useRef, useState } from 'react'
import { useAppStore } from '../../store'
import { invokeApp as invoke } from '../../lib/ipc'

type PortAvailabilityLabels = {
  checkingPort: string
  portAvailable: string
  portInUse: string
  portCheckFailed: string
}

export function usePortAvailability(labels: PortAvailabilityLabels) {
  const [portStatus, setPortStatus] = useState('')
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const generationRef = useRef(0)
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      generationRef.current += 1
      if (timerRef.current) clearTimeout(timerRef.current)
    }
  }, [])

  const checkPort = async (port: number, generation: number) => {
    if (!validPort(port)) return false
    try {
      const free = await invoke<boolean>('check_port', { port, host: '127.0.0.1' })
      if (!mountedRef.current || generation !== generationRef.current) return false
      setPortStatus(free ? labels.portAvailable : labels.portInUse)
      return free
    } catch (error) {
      if (!mountedRef.current || generation !== generationRef.current) return false
      setPortStatus(labels.portCheckFailed)
      useAppStore.getState().addRuntimeWarning(`${labels.portCheckFailed}: ${String(error)}`)
      return false
    }
  }

  const schedulePortCheck = (port: number) => {
    if (timerRef.current) clearTimeout(timerRef.current)
    const generation = ++generationRef.current
    if (!validPort(port)) return setPortStatus('')
    setPortStatus(labels.checkingPort)
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      void checkPort(port, generation)
    }, 300)
  }

  const resetPortCheck = () => {
    if (timerRef.current) clearTimeout(timerRef.current)
    generationRef.current += 1
    setPortStatus('')
  }

  const confirmPort = (port: number) => {
    setPortStatus(labels.checkingPort)
    if (timerRef.current) clearTimeout(timerRef.current)
    return checkPort(port, ++generationRef.current)
  }

  return { portStatus, setPortStatus, schedulePortCheck, confirmPort, resetPortCheck }
}
