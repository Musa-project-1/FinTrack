/**
 * Client-side <canvas> image compression for transaction attachments.
 * Skips PDFs and files already within maxBytes (default 512 KiB).
 * Scales down oversized JPEG/PNG/WebP images and iterates quality until <= maxBytes.
 */

const COMPRESSIBLE_MIMES = new Set(['image/jpeg', 'image/jpg', 'image/png', 'image/webp']);
const MAX_DIMENSIONS = [1600, 1200, 960, 720, 560];
const QUALITIES = [0.86, 0.74, 0.62, 0.5, 0.38];

const replaceExtension = (filename: string, ext: string): string => {
  const clean = filename.trim() || 'bukti';
  const stripped = clean.replace(/\.[^.]+$/, '');
  return `${stripped}.${ext}`;
};

const loadImageElement = (file: File): Promise<{ width: number; height: number; draw: (ctx: CanvasRenderingContext2D, w: number, h: number) => void; cleanup: () => void }> =>
  new Promise((resolve, reject) => {
    if (typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function' || typeof Image === 'undefined') {
      return reject(new Error('Image decoding unavailable'));
    }
    const url = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => {
      const width = img.naturalWidth || img.width;
      const height = img.naturalHeight || img.height;
      if (!width || !height) {
        URL.revokeObjectURL(url);
        return reject(new Error('Invalid image dimensions'));
      }
      resolve({
        width,
        height,
        draw: (ctx, w, h) => ctx.drawImage(img, 0, 0, w, h),
        cleanup: () => URL.revokeObjectURL(url),
      });
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error('Failed to decode image'));
    };
    img.src = url;
  });

const canvasToBlob = (canvas: HTMLCanvasElement, mime: string, quality: number): Promise<Blob | null> =>
  new Promise((resolve) => {
    if (typeof canvas.toBlob !== 'function') {
      resolve(null);
      return;
    }
    try {
      canvas.toBlob((blob) => resolve(blob), mime, quality);
    } catch {
      resolve(null);
    }
  });

export async function compressAttachmentImage(file: File, maxBytes = 512 * 1024): Promise<File> {
  if (!file || typeof file.size !== 'number') return file;

  const mime = String(file.type || '').toLowerCase().trim();
  const lowerName = String(file.name || '').toLowerCase();

  // Never compress PDFs or files already within the limit
  if (mime === 'application/pdf' || lowerName.endsWith('.pdf') || file.size <= maxBytes) {
    return file;
  }

  const isCompressible = COMPRESSIBLE_MIMES.has(mime) || /\.(jpe?g|png|webp)$/i.test(lowerName);
  if (!isCompressible) return file;

  // Clean fallback when DOM canvas is unavailable (e.g. headless/jsdom tests)
  if (typeof document === 'undefined' || typeof document.createElement !== 'function') {
    return file;
  }

  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext?.('2d');
  if (!ctx) return file;

  let decoded: Awaited<ReturnType<typeof loadImageElement>>;
  try {
    decoded = await loadImageElement(file);
  } catch {
    return file;
  }

  try {
    let bestBlob: Blob | null = null;
    let bestMime = 'image/jpeg';

    // Prefer WebP when input is PNG/WebP and encoder supports it; otherwise JPEG
    const preferredMimes = mime === 'image/png' || mime === 'image/webp'
      ? ['image/webp', 'image/jpeg']
      : ['image/jpeg'];

    for (const targetMime of preferredMimes) {
      for (const maxDim of MAX_DIMENSIONS) {
        const scale = Math.min(1, maxDim / Math.max(decoded.width, decoded.height));
        const targetW = Math.max(1, Math.round(decoded.width * scale));
        const targetH = Math.max(1, Math.round(decoded.height * scale));
        canvas.width = targetW;
        canvas.height = targetH;

        ctx.clearRect(0, 0, targetW, targetH);
        if (targetMime === 'image/jpeg') {
          ctx.fillStyle = '#ffffff';
          ctx.fillRect(0, 0, targetW, targetH);
        }
        decoded.draw(ctx, targetW, targetH);

        for (const quality of QUALITIES) {
          const blob = await canvasToBlob(canvas, targetMime, quality);
          if (!blob || blob.size === 0) continue;
          // Some engines silently fall back from image/webp to image/png
          const actualMime = blob.type || targetMime;
          if (targetMime === 'image/webp' && actualMime !== 'image/webp') {
            break;
          }
          if (!bestBlob || blob.size < bestBlob.size) {
            bestBlob = blob;
            bestMime = actualMime;
          }
          if (blob.size <= maxBytes) {
            const ext = actualMime === 'image/webp' ? 'webp' : 'jpg';
            return new File([blob], replaceExtension(file.name, ext), {
              type: actualMime,
              lastModified: Date.now(),
            });
          }
        }
      }
    }

    if (bestBlob && bestBlob.size < file.size) {
      const ext = bestMime === 'image/webp' ? 'webp' : 'jpg';
      return new File([bestBlob], replaceExtension(file.name, ext), {
        type: bestMime,
        lastModified: Date.now(),
      });
    }
    return file;
  } finally {
    decoded.cleanup();
    canvas.width = 0;
    canvas.height = 0;
  }
}
