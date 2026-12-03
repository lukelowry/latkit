/** Describes the browser's high-performance renderer, and the browser, as in
 * `<renderer> - Chrome <n>`. Times compare only on the same renderer and browser. */
export async function machine(): Promise<string> {
  const gl = new OffscreenCanvas(1, 1).getContext('webgl2', {
    powerPreference: 'high-performance',
  });
  const debug = gl?.getExtension('WEBGL_debug_renderer_info');
  const renderer = gl
    ? String(gl.getParameter(debug?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER))
    : 'unknown renderer';
  gl?.getExtension('WEBGL_lose_context')?.loseContext();
  const agent = navigator.userAgent;
  const [browser, version] = (
    [
      ['Firefox', /Firefox\/(\d+)/],
      ['Chrome', /Chrome\/(\d+)/],
      ['WebKit', /Version\/(\d+)[\d.]* Safari/],
    ] as const
  )
    .map(([name, pattern]) => [name, pattern.exec(agent)?.[1]] as const)
    .find(([, version]) => version) ?? ['browser', 'unknown'];
  return `${renderer} - ${browser} ${version}`;
}
