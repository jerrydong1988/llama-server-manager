import { useCallback, useEffect, useRef, useState } from 'react'
import { BundleType, getBundleType } from '@tauri-apps/api/app'
import { confirm, message } from '@tauri-apps/plugin-dialog'
import { relaunch } from '@tauri-apps/plugin-process'
import { check, type DownloadEvent, type Update } from '@tauri-apps/plugin-updater'
import { invokeApp as invoke } from '../lib/ipc'

export interface AppUpdateInfo {
  latest_version: string
  progress: number | null
  busy: boolean
}

interface AppUpdaterCopy {
  updateReadyTitle: string
  updateInstallDescription: string
  updateActiveWorkloadsDescription: string
  updateMaintenanceTitle: string
  updateMaintenanceDescription: string
  updateMaintenanceNow: string
  updateInstallNow: string
  updateLater: string
  updateFailedTitle: string
  updateFailedDescription: string
}

const UPDATE_RETRY_DELAYS_MS = [5_000, 30_000, 120_000]
const UPDATE_PERIODIC_CHECK_MS = 6 * 60 * 60_000

export function useAppUpdater(hasRunningInstances: boolean, copy: AppUpdaterCopy) {
  const [updateInfo, setUpdateInfo] = useState<AppUpdateInfo | null>(null)
  const [checking, setChecking] = useState(false)
  const [checkError, setCheckError] = useState<string | null>(null)
  const updateRef = useRef<Update | null>(null)
  const checkInFlightRef = useRef(false)
  const installingRef = useRef(false)
  const downloadedUpdateRef = useRef<Update | null>(null)
  const disposedRef = useRef(false)

  const checkForUpdate = useCallback(async () => {
    if (checkInFlightRef.current || installingRef.current) return true
    checkInFlightRef.current = true
    setChecking(true)
    setCheckError(null)
    try {
      const bundleType = await getBundleType()
      const update = await (async () => {
        // Tauri returns null for an unbundled/portable executable despite the
        // JS return type. Installer updates cannot replace that deployment.
        if (!bundleType || bundleType === BundleType.Deb || bundleType === BundleType.Rpm) return null
        const target = bundleType === BundleType.Nsis
          ? 'windows-x86_64-nsis'
          : bundleType === BundleType.Msi
            ? 'windows-x86_64-msi'
            : undefined
        return check({ timeout: 15_000, target })
      })()

      if (disposedRef.current) {
        if (update) void update.close().catch(() => {})
        return true
      }
      const previous = updateRef.current
      updateRef.current = update
      if (previous && previous !== update) void previous.close().catch(() => {})
      setUpdateInfo(update
        ? { latest_version: update.version, progress: null, busy: false }
        : null)
      return true
    } catch (error) {
      if (!disposedRef.current) setCheckError(String(error))
      return false
    } finally {
      checkInFlightRef.current = false
      if (!disposedRef.current) setChecking(false)
    }
  }, [])

  useEffect(() => {
    disposedRef.current = false
    let retryTimer: number | undefined
    const runWithRetry = async (attempt: number) => {
      const succeeded = await checkForUpdate()
      if (disposedRef.current || succeeded || attempt >= UPDATE_RETRY_DELAYS_MS.length) return
      retryTimer = window.setTimeout(
        () => void runWithRetry(attempt + 1),
        UPDATE_RETRY_DELAYS_MS[attempt],
      )
    }

    void runWithRetry(0)
    const periodicTimer = window.setInterval(
      () => void runWithRetry(0),
      UPDATE_PERIODIC_CHECK_MS,
    )

    return () => {
      disposedRef.current = true
      if (retryTimer !== undefined) window.clearTimeout(retryTimer)
      window.clearInterval(periodicTimer)
      const update = updateRef.current
      updateRef.current = null
      if (update) void update.close().catch(() => {})
    }
  }, [checkForUpdate])

  const installUpdate = async () => {
    const update = updateRef.current
    if (!update || updateInfo?.busy || installingRef.current || checkInFlightRef.current) return
    installingRef.current = true
    setUpdateInfo(current => current ? { ...current, busy: true } : current)
    let preparingRuntime = false
    try {
      const proxyStatus = await invoke<{ running: boolean }>('get_proxy_status').catch(() => null)
      const hasActiveWorkloads = hasRunningInstances || proxyStatus?.running === true
      const accepted = await confirm(
        hasActiveWorkloads
          ? copy.updateActiveWorkloadsDescription
          : copy.updateInstallDescription,
        {
          title: copy.updateReadyTitle,
          kind: hasActiveWorkloads ? 'warning' : 'info',
          okLabel: copy.updateInstallNow,
          cancelLabel: copy.updateLater,
        },
      )
      if (!accepted) {
        installingRef.current = false
        setUpdateInfo(current => current ? { ...current, progress: null, busy: false } : current)
        return
      }

      let downloaded = 0
      let contentLength = 0
      const onDownloadEvent = (event: DownloadEvent) => {
        if (event.event === 'Started') {
          downloaded = 0
          contentLength = event.data.contentLength ?? 0
          setUpdateInfo(current => current
            ? { ...current, progress: contentLength > 0 ? 0 : null, busy: true }
            : current)
        } else if (event.event === 'Progress') {
          downloaded += event.data.chunkLength
          const progress = contentLength > 0
            ? Math.min(99, Math.round((downloaded / contentLength) * 100))
            : null
          setUpdateInfo(current => current ? { ...current, progress, busy: true } : current)
        } else if (event.event === 'Finished') {
          setUpdateInfo(current => current ? { ...current, progress: 100, busy: true } : current)
        }
      }

      setUpdateInfo(current => current ? { ...current, progress: 0, busy: true } : current)
      if (downloadedUpdateRef.current !== update) {
        await update.download(onDownloadEvent, { timeout: 15 * 60_000 })
        downloadedUpdateRef.current = update
      }
      preparingRuntime = true
      const targetContract = typeof update.rawJson.runtimeCompatibility === 'string'
        ? update.rawJson.runtimeCompatibility : null
      type Preparation = 'ready' | 'requires_restart'
      let decision = await invoke<Preparation>('prepare_app_update', { targetContract, allowRestart: false })
      if (decision === 'requires_restart') {
        const restart = await confirm(copy.updateMaintenanceDescription, {
          title: copy.updateMaintenanceTitle,
          kind: 'warning',
          okLabel: copy.updateMaintenanceNow,
          cancelLabel: copy.updateLater,
        })
        if (!restart) {
          installingRef.current = false
          setUpdateInfo(current => current ? { ...current, progress: null, busy: false } : current)
          return
        }
        decision = await invoke<Preparation>('prepare_app_update', { targetContract, allowRestart: true })
      }
      if (decision !== 'ready') throw new Error('Runtime update preparation was not acknowledged')
      await update.install()
      downloadedUpdateRef.current = null
      await relaunch()
    } catch (error) {
      let failure = String(error)
      if (preparingRuntime) {
        try {
          await invoke('resume_app_after_update')
        } catch (resumeError) {
          failure += `\n\n${String(resumeError)}`
        }
      }
      installingRef.current = false
      setUpdateInfo(current => current ? { ...current, progress: null, busy: false } : current)
      await message(`${copy.updateFailedDescription}\n\n${failure}`, {
        title: copy.updateFailedTitle,
        kind: 'error',
      })
    }
  }

  return { updateInfo, installUpdate, checkForUpdate, checking, checkError }
}
