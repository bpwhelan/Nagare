<script module>
  let nextIconId = 0;
</script>

<script>
  const uid = `nagare-icon-${++nextIconId}`;
</script>

<svg class="nagare-icon" viewBox="0 0 512 512" fill="none" aria-hidden="true" focusable="false">
  <defs>
    <linearGradient id={`${uid}-left`} x1="48" y1="274" x2="230" y2="148" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#a573ff" />
      <stop offset="48%" stop-color="#7642f5" />
      <stop offset="86%" stop-color="#4827ad" />
      <stop offset="100%" stop-color="#351b87" />
    </linearGradient>
    <linearGradient id={`${uid}-right`} x1="348" y1="368" x2="460" y2="90" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#1e48be" />
      <stop offset="28%" stop-color="#2e74ec" />
      <stop offset="66%" stop-color="#38b2f8" />
      <stop offset="100%" stop-color="#45ebc9" />
    </linearGradient>
    <linearGradient id={`${uid}-ribbon`} x1="58" y1="58" x2="454" y2="434" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#c68dff" />
      <stop offset="28%" stop-color="#8b5cf6" />
      <stop offset="62%" stop-color="#468df7" />
      <stop offset="100%" stop-color="#36d7e4" />
    </linearGradient>
    <linearGradient id={`${uid}-sheen`} x1="60" y1="56" x2="368" y2="352" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#f7f0ff" stop-opacity="0.34" />
      <stop offset="40%" stop-color="#e5d0ff" stop-opacity="0.14" />
      <stop offset="78%" stop-color="#bae6fd" stop-opacity="0.04" />
      <stop offset="100%" stop-color="#99f6e4" stop-opacity="0" />
    </linearGradient>
    <linearGradient id={`${uid}-right-sheen`} x1="464" y1="88" x2="366" y2="218" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#ecfffc" stop-opacity="0.32" />
      <stop offset="56%" stop-color="#7dd3fc" stop-opacity="0.08" />
      <stop offset="100%" stop-color="#38bdf8" stop-opacity="0" />
    </linearGradient>
    <linearGradient id={`${uid}-bubble`} x1="48" y1="296" x2="226" y2="442" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#6441e4" />
      <stop offset="100%" stop-color="#3b31a8" />
    </linearGradient>
    <linearGradient id={`${uid}-bubble-sheen`} x1="52" y1="296" x2="180" y2="356" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#efe3ff" stop-opacity="0.24" />
      <stop offset="100%" stop-color="#c4b5fd" stop-opacity="0" />
    </linearGradient>
    <linearGradient id={`${uid}-lines`} x1="72" y1="322" x2="196" y2="398" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#f4ecff" />
      <stop offset="100%" stop-color="#cde5ff" />
    </linearGradient>
  </defs>
  <path
    d="M 46 254 L 46 130 C 46 78, 88 52, 140 66 C 196 82, 232 154, 246 248 C 194 210, 128 212, 74 256 C 60 268, 46 268, 46 254 Z"
    fill={`url(#${uid}-left)`}
  />
  <path
    d="M 364 452 C 426 460, 468 418, 468 352 L 468 118 C 468 92, 446 78, 422 92 C 380 116, 360 156, 360 214 L 360 338 C 360 374, 348 424, 364 452 Z"
    fill={`url(#${uid}-right)`}
  />
  <path
    d="M 46 130 C 46 70, 100 44, 156 70 C 220 98, 262 186, 318 270 C 356 326, 396 354, 430 345 C 452 339, 464 322, 468 300 L 468 352 C 468 420, 424 460, 364 452 C 304 444, 262 394, 210 308 C 166 234, 126 168, 84 162 C 62 159, 50 172, 46 194 Z"
    fill={`url(#${uid}-ribbon)`}
  />
  <path
    d="M 46 130 C 46 70, 100 44, 156 70 C 220 98, 262 186, 318 270 C 352 320, 386 348, 420 347 C 382 354, 346 328, 310 276 C 254 192, 210 108, 150 80 C 104 58, 58 82, 46 130 Z"
    fill={`url(#${uid}-sheen)`}
  />
  <path
    d="M 468 118 C 468 92, 446 78, 422 92 C 380 116, 360 156, 360 214 C 368 164, 388 126, 426 104 C 446 92, 464 100, 468 118 Z"
    fill={`url(#${uid}-right-sheen)`}
  />
  <path
    d="M 82 296 L 146 296 C 170 296, 186 306, 200 328 L 222 364 C 236 386, 224 422, 194 422 L 160 422 L 154 446 C 152 454, 142 456, 137 449 L 118 422 L 82 422 C 62 422, 46 406, 46 386 L 46 332 C 46 312, 62 296, 82 296 Z"
    fill={`url(#${uid}-bubble)`}
  />
  <path
    d="M 82 296 L 146 296 C 170 296, 186 306, 200 328 C 184 312, 168 306, 146 306 L 82 306 C 64 306, 52 318, 46 336 L 46 332 C 46 312, 62 296, 82 296 Z"
    fill={`url(#${uid}-bubble-sheen)`}
  />
  <rect x="74" y="325" width="92" height="17" rx="8.5" fill={`url(#${uid}-lines)`} />
  <rect x="74" y="353" width="116" height="17" rx="8.5" fill={`url(#${uid}-lines)`} />
  <rect x="74" y="381" width="74" height="17" rx="8.5" fill={`url(#${uid}-lines)`} />
</svg>

<style>
  .nagare-icon {
    display: block;
    width: 100%;
    height: 100%;
  }
</style>
