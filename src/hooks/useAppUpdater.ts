import { useCallback, useEffect, useRef, useState } from 'react'
import { BundleType, getBundleType } from '@tauri-apps/api/app'
import { confirm, message } from '@tauri-apps/plugin-dialog'
import { relaunch } from '@tauri-apps/plugin-process'
import { check, type Update } from '@tauri-apps/plugin-updater'
import { Channel, invokeApp as invoke, Resource } from '../lib/ipc'

interface DownloadProgress {
  source: 'primary' | 'github'
  downloaded: number
  total: number | null
}

export interface AppUpdateInfo {
  latest_version: string
  progress: number | null
  busy: boolean
  source: DownloadProgress['source']
}

interface CheckedUpdate {
  metadata: Update
  payload?: Resource
}

function closeUpdate(update: CheckedUpdate | null) {
  if (update?.payload) void update.payload.close().catch(() => {})
  if (update) void update.metadata.close().catch(() => {})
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
  const updateRef = useRef<CheckedUpdate | null>(null)
  const checkInFlightRef = useRef(false)
  const installingRef = useRef(false)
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
            ? 'windows-x86_64-msi-direct'
            : undefined
        return check({ timeout: 15_000, target })
      })()

      if (disposedRef.current) {
        if (update) void update.close().catch(() => {})
        return true
      }
      closeUpdate(updateRef.current)
      updateRef.current = update ? { metadata: update } : null
      setUpdateInfo(update
        ? { latest_version: update.version, progress: null, busy: false, source: 'primary' }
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
      closeUpdate(updateRef.current)
      updateRef.current = null
    }
  }, [checkForUpdate])

  const installUpdate = async () => {
    const update = updateRef.current
    if (!update || updateInfo?.busy || installingRef.current || checkInFlightRef.current) return
    installingRef.current = true
    setUpdateInfo(current => current ? { ...current, busy: true, source: update.payload ? current.source : 'primary' } : current)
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

      if (!update.payload) {
        const onProgress = new Channel<DownloadProgress>()
        onProgress.onmessage = ({ source, downloaded, total }) => {
          if (updateRef.current !== update) return
          const progress = downloaded === 0 ? 0 : total ? Math.min(99, Math.round(downloaded / total * 100)) : null
          setUpdateInfo(current => current ? { ...current, source, progress } : current)
        }
        try {
          const rid = await invoke<number>('download_app_update', { rid: update.metadata.rid, onProgress })
          const payload = new Resource(rid)
          if (updateRef.current !== update) {
            await payload.close()
            return
          }
          update.payload = payload
        } finally {
          onProgress.onmessage = () => {}
        }
      }
      setUpdateInfo(current => current ? { ...current, progress: 100 } : current)
      preparingRuntime = true
      const targetContract = typeof update.metadata.rawJson.runtimeCompatibility === 'string'
        ? update.metadata.rawJson.runtimeCompatibility : null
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
      await invoke('install_downloaded_app_update', { rid: update.payload.rid })
      update.payload = undefined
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
