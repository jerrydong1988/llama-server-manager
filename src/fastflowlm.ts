import { useCallback, useEffect, useState } from 'react'
import { invokeApp } from './lib/ipc'

export interface FlmModel {
  name: string
  installed: boolean
  label?: string[]
  model_kind?: string
  details?: {family?:string;parameter_size?:string}
  backend?:string
  available_backends?: string[]
  default_context_length?: number
  platform?: string
  base_model?: string
  can_update?:boolean
  size?:number
}
export type FlmRole = 'chat'|'embedding'|'rerank'|'asr'|'decision'
export function flmRole(m:FlmModel):FlmRole {
  const tags=m.label ?? []
  if(tags.includes('transcription') || /^(whisper|cohere-transcribe|parakeet-tdt|r2t2)/.test(m.details?.family ?? '')) return 'asr'
  if(tags.includes('decision')) return 'decision'
  if(tags.includes('embedding') || tags.includes('embeddings') || m.model_kind==='embedding') return 'embedding'
  if(tags.includes('rerank') || tags.includes('reranking') || m.model_kind==='rerank') return 'rerank'
  return 'chat'
}
interface Catalog {
  models: FlmModel[]
  validation?: { ready?: boolean;npu_platform?:string }
  managedRoot?:string
}
export function useFlmCatalog(engineId:string,root:string){
  const [version,bump]=useState(0)
  const refresh=useCallback(()=>bump(n=>n+1),[])
  const [result,setResult]=useState<Catalog & {loading:boolean;error:string;key:string}>({models:[],loading:false,error:'',key:''})
  const key=JSON.stringify([engineId,root,version])
  useEffect(()=>{
    if(!engineId) return
    let active=true
    const timer=setTimeout(()=>{
      void invokeApp<Catalog>('flm_catalog',{engineId,root}).then(data=>{
        if(active)setResult({...data,models:data.models ?? [],loading:false,error:'',key})
      }).catch((e:unknown)=>{if(active)setResult({models:[],loading:false,error:String(e),key})})
    },250)
    return ()=>{active=false;clearTimeout(timer)}
  },[engineId,key,root])
  const value:Catalog & {loading:boolean;error:string}=result.key===key?result:{models:[],loading:!!engineId,error:''}
  return {...value,refresh}
}
