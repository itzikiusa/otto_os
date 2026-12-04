// Shared canvas export helpers — SVG→PNG download + copy-source-to-clipboard.
// Used by both MermaidCanvas and D2Canvas zoombars (their preview is always an
// inline <svg>, regardless of which renderer produced it).

export const MAX_EXPORT_PIXELS = 4_194_304;
export const MAX_EXPORT_DIM = 4096;

export interface PngExportResult {
  width: number;
  height: number;
  scaledDown: boolean;
}

/** Rasterize an on-screen <svg> to a PNG and trigger a browser download within
 *  a bounded raster pixel budget. Rejects with a descriptive Error on failure. */
export function svgToPngDownload(
  svgEl: SVGSVGElement,
  filename: string,
  scale = 2,
): Promise<PngExportResult> {
  const vb = svgEl.viewBox?.baseVal;
  const w = Math.max(1, (vb && vb.width) || svgEl.getBoundingClientRect().width || 800);
  const h = Math.max(1, (vb && vb.height) || svgEl.getBoundingClientRect().height || 600);

  let effectiveScale = Math.max(0.1, scale);
  let scaledDown = false;
  if (w * effectiveScale > MAX_EXPORT_DIM) {
    effectiveScale = MAX_EXPORT_DIM / w;
    scaledDown = true;
  }
  if (h * effectiveScale > MAX_EXPORT_DIM) {
    effectiveScale = Math.min(effectiveScale, MAX_EXPORT_DIM / h);
    scaledDown = true;
  }
  const areaAtScale = w * h * effectiveScale * effectiveScale;
  if (areaAtScale > MAX_EXPORT_PIXELS) {
    effectiveScale = Math.sqrt(MAX_EXPORT_PIXELS / (w * h));
    scaledDown = true;
  }
  const outW = Math.max(1, Math.round(w * effectiveScale));
  const outH = Math.max(1, Math.round(h * effectiveScale));

  const clone = svgEl.cloneNode(true) as SVGSVGElement;
  clone.setAttribute('width', String(outW));
  clone.setAttribute('height', String(outH));
  clone.style.maxWidth = '';
  clone.style.width = '';
  clone.style.height = '';
  const xml = new XMLSerializer().serializeToString(clone);
  const svgBlob = new Blob([xml], { type: 'image/svg+xml;charset=utf-8' });
  const svgUrl = URL.createObjectURL(svgBlob);

  return new Promise<PngExportResult>((resolve, reject) => {
    const img = new Image();
    img.onerror = () => {
      URL.revokeObjectURL(svgUrl);
      reject(new Error('Couldn’t rasterize the SVG diagram.'));
    };
    img.onload = () => {
      URL.revokeObjectURL(svgUrl);
      const canvas = document.createElement('canvas');
      canvas.width = outW;
      canvas.height = outH;
      const ctx = canvas.getContext('2d');
      if (!ctx) {
        reject(new Error('Canvas 2D rendering context is unavailable.'));
        return;
      }
      // A white backing so the PNG isn't transparent (diagrams read on either
      // theme, but a downloaded image should look right dropped into a doc/slide).
      ctx.fillStyle = '#ffffff';
      ctx.fillRect(0, 0, outW, outH);
      ctx.drawImage(img, 0, 0, outW, outH);
      canvas.toBlob((blob) => {
        if (!blob) {
          reject(new Error('Couldn’t encode PNG image.'));
          return;
        }
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = filename;
        a.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
        resolve({ width: outW, height: outH, scaledDown });
      }, 'image/png');
    };
    img.src = svgUrl;
  });
}
