function isExternal(value: string) {
  if (!value.startsWith('https://') || /[\s\\]/.test(value)) return false
  try {
    const url = new URL(value)
    return Boolean(url.hostname) && !url.username && !url.password
  } catch {
    return false
  }
}

function isGuideImage(value: string) {
  if (/^data:image\/(?:png|jpeg|gif|webp|avif);base64,[a-z0-9+/]+={0,2}$/i.test(value)) return true
  if (isExternal(value)) return true
  if (!value.startsWith('/docs/guide/')) return false
  return value.slice('/docs/guide/'.length).split('/').every(part =>
    part !== '.' && part !== '..' && /^[\w.-]+$/.test(part))
}

export function sanitizeGuide(html: string): string {
  const allowedTags = new Set([
    'A', 'B', 'BLOCKQUOTE', 'BR', 'CODE', 'DIV', 'EM', 'H1', 'H2', 'H3', 'H4',
    'HR', 'I', 'IMG', 'LI', 'OL', 'P', 'PRE', 'SPAN', 'STRONG', 'TABLE',
    'TBODY', 'TD', 'TH', 'THEAD', 'TR', 'UL',
  ])
  const allowedAttrs = new Set(['href', 'src', 'alt', 'title', 'id', 'class', 'loading', 'decoding', 'width', 'height'])
  const template = document.createElement('template')
  template.innerHTML = html

  const cleanNode = (node: Node) => {
    for (const child of Array.from(node.childNodes)) {
      if (child.nodeType !== Node.ELEMENT_NODE) {
        continue
      }

      const element = child as HTMLElement
      if (!allowedTags.has(element.tagName)) {
        element.remove()
        continue
      }

      for (const attr of Array.from(element.attributes)) {
        const name = attr.name.toLowerCase()
        const value = attr.value.trim()
        if (!allowedAttrs.has(name)) {
          element.removeAttribute(attr.name)
        } else if (name === 'href') {
          if (element.tagName !== 'A' || (!value.startsWith('#') && !isExternal(value))) {
            element.removeAttribute(attr.name)
          } else {
            element.setAttribute('href', value)
          }
        } else if (name === 'src') {
          if (element.tagName !== 'IMG' || !isGuideImage(value)) element.removeAttribute(attr.name)
          else element.setAttribute('src', value)
        }
      }

      if (element.tagName === 'A' && element.getAttribute('href')?.startsWith('https://')) {
        element.setAttribute('rel', 'noopener noreferrer')
      }
      if (element.tagName === 'IMG') {
        element.setAttribute('loading', 'lazy')
        element.setAttribute('decoding', 'async')
      }

      cleanNode(element)
    }
  }

  cleanNode(template.content)
  return template.innerHTML
}
