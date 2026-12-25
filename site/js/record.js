// The record: one ray-traced disc in a fragment shader, no 3D library.
// createRecord(canvas) returns null when WebGL is unavailable, in which case
// the CSS still behind the canvas stays visible.
window.createRecord = (() => {
  const VERTEX = `attribute vec2 p; void main(){ gl_Position = vec4(p, 0., 1.); }`;

  const FRAGMENT = `
precision highp float;
uniform vec2 uRes;
uniform vec2 uTilt;    // pitch, yaw in radians
uniform vec3 uPlace;   // centre x, centre y, radius (in half-heights)
uniform float uSpin;
uniform float uLight;  // light sweep
uniform sampler2D uLabel;

const vec3 VINYL = vec3(.30, .87, .37);

float hash(float n){ return fract(sin(n * 127.1) * 43758.5453); }
float noise(float x){ float i = floor(x), f = fract(x); f = f*f*(3.-2.*f); return mix(hash(i), hash(i+1.), f); }

mat3 pose(vec2 t){
  float a = cos(t.x), b = sin(t.x), c = cos(t.y), d = sin(t.y);
  return mat3(c, 0., -d, 0., 1., 0., d, 0., c) * mat3(1., 0., 0., 0., a, b, 0., -b, a);
}

// Circular grooves scatter light across the groove, never along it. That is
// what turns a round lamp into the two opposing fans you see on real vinyl.
float groove(vec3 T, vec3 V, vec3 L, float tight){
  vec3 H = normalize(L + V);
  float th = dot(T, H);
  return pow(max(0., 1. - th*th), tight);
}

void main(){
  vec2 uv = (gl_FragCoord.xy * 2. - uRes) / uRes.y;
  vec3 ro = vec3(0., 0., 5.);
  vec3 rd = normalize(vec3(uv, -5.));
  vec3 C = vec3(uPlace.xy, 0.);
  float R = uPlace.z;
  mat3 M = pose(uTilt);
  vec3 X = M[0], Y = M[1], N = M[2];
  float px = 2.2 / (uRes.y * R);

  float den = dot(rd, N);
  vec3 P = ro + rd * (dot(C - ro, N) / den);
  vec2 q = vec2(dot(P - C, X), dot(P - C, Y)) / R;
  float r = length(q);

  // Lower face, for the thickness of the pressing.
  vec3 C2 = C - N * .026 * R;
  vec3 P2 = ro + rd * (dot(C2 - ro, N) / den);
  float r2 = length(vec2(dot(P2 - C2, X), dot(P2 - C2, Y))) / R;

  float top = 1. - smoothstep(1. - px, 1. + px, r);
  float hole = smoothstep(.022 - px, .022 + px, r);
  float edge = (1. - smoothstep(1. - px, 1. + px, r2)) * (1. - top);

  vec3 V = -rd;
  vec2 dir = q / max(r, 1e-4);
  vec3 T = normalize(-dir.y * X + dir.x * Y);
  vec3 B = dir.x * X + dir.y * Y;

  vec3 key  = normalize(vec3(-.55 + uLight * .9, .95, .75));
  vec3 fill = normalize(vec3(.95, -.35 + uLight * .3, .55));
  vec3 back = normalize(vec3(.5 - uLight * .5, .75, -.85));

  // Track bands: loud passages cut wider grooves than quiet ones.
  float band = noise(r * 46.) * .55 + noise(r * 131. + 9.) * .3 + noise(r * 370. + 3.) * .15;
  float gap = 1.;
  gap *= smoothstep(.0, .005, abs(r - .52));
  gap *= smoothstep(.0, .005, abs(r - .655));
  gap *= smoothstep(.0, .005, abs(r - .80));
  float played = smoothstep(.405, .412, r) * (1. - smoothstep(.965, .972, r));

  float k1 = groove(T, V, key, mix(70., 26., band));
  float k2 = groove(T, V, fill, mix(120., 44., band));
  float wide = groove(T, V, key, 7.);

  // Dye in the vinyl: light from behind blooms through it.
  float through = .5 + .5 * dot(B, back);
  float depth = mix(.34, .62, through);
  vec3 col = VINYL * depth * (.80 + .26 * band * played);
  col = mix(col, VINYL * VINYL * .5, .35 * (1. - through));
  col += VINYL * wide * .26;
  col += vec3(.86, 1., .86) * k1 * (.24 + .52 * band) * mix(.35, 1., played) * mix(.35, 1., gap);
  col += vec3(.62, 1., .74) * k2 * (.10 + .30 * band) * mix(.3, 1., played);
  col *= mix(.62, 1., gap);

  // Smooth lead-in, dead wax and outer bead reflect like glass instead.
  float glass = pow(max(0., dot(reflect(rd, N), key)), 90.);
  col += vec3(1.) * glass * (1. - played) * .8;
  col += VINYL * smoothstep(.978, .99, r) * .35;

  // Label.
  float ca = cos(uSpin), sa = sin(uSpin);
  vec2 lq = mat2(ca, -sa, sa, ca) * q;
  float lab = 1. - smoothstep(.335 - px, .335 + px, r);
  vec3 paper = texture2D(uLabel, lq / .67 * vec2(1., 1.) + .5).rgb;
  float sheen = .82 + .34 * max(0., dot(N, key)) + .06 * noise(lq.x * 160.) * noise(lq.y * 160.);
  col = mix(col, paper * sheen, lab);
  col *= 1. - .45 * (smoothstep(.335, .345, r) - smoothstep(.345, .372, r));

  vec3 rim = VINYL * (.5 + .9 * pow(max(0., dot(normalize(vec3(uv - uPlace.xy, .2)), normalize(vec3(-.3 + uLight, -.8, .4)))), 3.));

  float a = max(top * hole, edge);
  vec3 outc = mix(rim, col, top);
  outc += (hash(dot(gl_FragCoord.xy, vec2(.0671, .5837))) - .5) * .012;
  gl_FragColor = vec4(clamp(outc, 0., 1.) * a, a);
}`;

  function drawLabel() {
    const size = 768;
    const c = document.createElement("canvas");
    c.width = size;
    c.height = size;
    const x = c.getContext("2d");
    const mid = size / 2;
    x.fillStyle = "#15171a";
    x.fillRect(0, 0, size, size);
    x.strokeStyle = "#79ec83";
    x.lineWidth = 3;
    x.beginPath();
    x.arc(mid, mid, mid * 0.93, 0, Math.PI * 2);
    x.stroke();
    x.fillStyle = "#79ec83";
    x.textAlign = "center";
    x.textBaseline = "middle";
    x.font = "800 150px 'Mona Sans', 'Avenir Next', sans-serif";
    x.fillText("Viby", mid, mid * 0.52);
    x.font = "500 31px 'Mona Sans', 'Avenir Next', sans-serif";
    x.fillText("Your library, side A", mid, mid * 1.42);
    x.fillText("33⅓ rpm", mid, mid * 1.55);
    x.beginPath();
    x.arc(mid, mid, mid * 0.15, 0, Math.PI * 2);
    x.fill();
    return c;
  }

  return (canvas) => {
    const gl = canvas.getContext("webgl", {
      alpha: true,
      premultipliedAlpha: true,
      preserveDrawingBuffer: matchMedia("(prefers-reduced-motion: reduce)")
        .matches,
      antialias: false,
      powerPreference: "high-performance",
    });
    if (!gl) return null;

    const program = gl.createProgram();
    for (const [type, source] of [
      [gl.VERTEX_SHADER, VERTEX],
      [gl.FRAGMENT_SHADER, FRAGMENT],
    ]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        console.warn("Record shader:", gl.getShaderInfoLog(shader));
        return null;
      }
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    // biome-ignore lint/correctness/useHookAtTopLevel: a WebGL call, not a React hook
    gl.useProgram(program);

    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 3, -1, -1, 3]),
      gl.STATIC_DRAW,
    );
    gl.enableVertexAttribArray(0);
    gl.bindAttribLocation(program, 0, "p");
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    for (const [key, value] of [
      [gl.TEXTURE_MIN_FILTER, gl.LINEAR],
      [gl.TEXTURE_MAG_FILTER, gl.LINEAR],
      [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE],
      [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE],
    ])
      gl.texParameteri(gl.TEXTURE_2D, key, value);
    const upload = () =>
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGB,
        gl.RGB,
        gl.UNSIGNED_BYTE,
        drawLabel(),
      );
    upload();

    const at = Object.fromEntries(
      ["uRes", "uTilt", "uPlace", "uSpin", "uLight"].map((name) => [
        name,
        gl.getUniformLocation(program, name),
      ]),
    );

    let last = null;
    const draw = (pose) => {
      last = pose;
      gl.uniform2f(at.uRes, canvas.width, canvas.height);
      gl.uniform2f(at.uTilt, pose.pitch, pose.yaw);
      gl.uniform3f(at.uPlace, pose.x, pose.y, pose.radius);
      gl.uniform1f(at.uSpin, pose.spin);
      gl.uniform1f(at.uLight, pose.light);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    };

    const resize = () => {
      const { clientWidth: w, clientHeight: h } = canvas;
      // Cap the pixel count: beyond this nobody can see the difference.
      const ratio = Math.min(
        window.devicePixelRatio || 1,
        2,
        Math.sqrt(3.2e6 / Math.max(1, w * h)),
      );
      canvas.width = Math.round(w * ratio);
      canvas.height = Math.round(h * ratio);
      gl.viewport(0, 0, canvas.width, canvas.height);
      // Resizing clears the canvas, and a still page has no next frame.
      if (last) draw(last);
    };
    new ResizeObserver(resize).observe(canvas);
    resize();

    canvas.classList.add("is-live");
    return {
      refreshLabel() {
        upload();
        if (last) draw(last);
      },
      draw,
    };
  };
})();
