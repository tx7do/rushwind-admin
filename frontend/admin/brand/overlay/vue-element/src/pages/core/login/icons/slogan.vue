<template>
  <!-- 品牌标识「锐风 RushWind」v3 登录页插画（几何同源 docs/brand/rushwind-icon.svg 主标）：
       R 字主标（外层斜切主干 + 内层螺旋回旋 + 双道风线）+ 能量流光沿笔画巡航 +
       呼吸辉光 + 双层对旋虚线环流 + 双彗星弧光反向绕行 + 四向漂移风痕 + 尾羽周期性呼出阵风。
       色板同源品牌蓝：#1978F3 → #0450C2，渐变方向与徽章一致（左上 → 右下）。
       全部动效走 CSS keyframes，prefers-reduced-motion 下整体静止；
       浮动动效由父级样式提供（login 页 .slogan-icon 的 slogan-float）。 -->
  <svg
    class="rw-slogan"
    viewBox="0 0 560 560"
    xmlns="http://www.w3.org/2000/svg"
    role="img"
    aria-label="RushWind Admin"
  >
    <defs>
      <linearGradient
        id="rw-slogan-grad"
        gradientUnits="userSpaceOnUse"
        x1="0"
        y1="0"
        x2="512"
        y2="512"
      >
        <stop offset="0" stop-color="#1978F3" />
        <stop offset="1" stop-color="#0450C2" />
      </linearGradient>
      <radialGradient id="rw-slogan-glow" cx="0.5" cy="0.5" r="0.5">
        <stop offset="0" stop-color="#1978F3" stop-opacity="0.14" />
        <stop offset="1" stop-color="#1978F3" stop-opacity="0" />
      </radialGradient>
      <!-- 斜切间隙：外层主干右下弧端裁出与内层螺旋臂的干净分界（同 rushwind-icon.svg） -->
      <clipPath id="rw-slogan-rclip">
        <path d="M 0 0 H 512 V 325 L 285 325 L 250 265 L 512 265 V 512 H 0 Z" />
      </clipPath>
    </defs>

    <!-- 呼吸辉光 -->
    <circle class="rw-glow" cx="280" cy="250" r="252" fill="url(#rw-slogan-glow)" />

    <!-- 双层对旋虚线环流 -->
    <circle
      class="rw-ring2"
      cx="280"
      cy="250"
      r="246"
      fill="none"
      stroke="#4D94F5"
      stroke-opacity="0.07"
      stroke-width="1.5"
      stroke-dasharray="2 16"
      stroke-linecap="round"
    />
    <circle
      class="rw-ring1"
      cx="280"
      cy="250"
      r="212"
      fill="none"
      stroke="#1978F3"
      stroke-opacity="0.14"
      stroke-width="1.5"
      stroke-dasharray="3 13"
      stroke-linecap="round"
    />

    <!-- 双彗星弧光：外圈亮蓝正向、内圈深蓝反向，绕环巡航 -->
    <circle
      class="rw-comet1"
      cx="280"
      cy="250"
      r="246"
      fill="none"
      stroke="#1978F3"
      stroke-opacity="0.8"
      stroke-width="5"
      stroke-linecap="round"
      stroke-dasharray="170 1376"
    />
    <circle
      class="rw-comet2"
      cx="280"
      cy="250"
      r="212"
      fill="none"
      stroke="#0450C2"
      stroke-opacity="0.65"
      stroke-width="4"
      stroke-linecap="round"
      stroke-dasharray="130 1202"
    />

    <!-- 轨道光点 -->
    <g class="rw-orbit">
      <circle cx="280" cy="95" r="4.5" fill="#1978F3" opacity="0.55" />
      <circle cx="280" cy="405" r="3" fill="#0450C2" opacity="0.45" />
    </g>
    <g class="rw-orbit2">
      <circle cx="435" cy="250" r="3.5" fill="#4D94F5" opacity="0.4" />
    </g>

    <!-- 四向漂移风痕 -->
    <g
      class="rw-streak"
      fill="none"
      stroke="#1978F3"
      stroke-opacity="0.12"
      stroke-width="10"
      stroke-linecap="round"
    >
      <path d="M52 190 H140 A20 20 0 0 0 120 156" />
    </g>
    <g
      class="rw-streak rw-s2"
      fill="none"
      stroke="#4D94F5"
      stroke-opacity="0.1"
      stroke-width="10"
      stroke-linecap="round"
    >
      <path d="M400 126 H494 A22 22 0 0 0 474 88" />
    </g>
    <g
      class="rw-streak rw-s3"
      fill="none"
      stroke="#1978F3"
      stroke-opacity="0.12"
      stroke-width="10"
      stroke-linecap="round"
    >
      <path d="M368 440 H480 A24 24 0 0 0 460 402" />
    </g>
    <g
      class="rw-streak rw-s4"
      fill="none"
      stroke="#4D94F5"
      stroke-opacity="0.09"
      stroke-width="10"
      stroke-linecap="round"
    >
      <path d="M84 465 H161 A18 18 0 0 0 143 435" />
    </g>

    <!-- R 字主标（几何取自 rushwind-icon：外层斜切主干 + 内层螺旋回旋 + 双道风线） -->
    <g transform="translate(280,250) scale(0.95) translate(-240,-257)">
      <g fill="none" stroke="url(#rw-slogan-grad)" stroke-linecap="round">
        <path
          clip-path="url(#rw-slogan-rclip)"
          d="M 130 366 L 168 242 C 192 168 254 148 306 148 C 358 148 384 182 380 222 C 376 262 338 288 286 300"
          stroke-width="50"
        />
        <path
          d="M 294 218 C 256 218 232 242 232 272 C 232 316 288 366 368 366 C 392 366 410 362 422 358"
          stroke-width="48"
        />
        <path
          d="M 118 202 C 124 200 130 204 132 210 C 134 216 130 222 124 224 L 62 241 C 58 242 57 238 61 236 Z"
          fill="url(#rw-slogan-grad)"
          stroke="none"
        />
        <path
          d="M 100 256 C 107 254 114 258 116 265 C 118 272 114 279 107 281 L 38 300 C 34 301 33 296 37 294 Z"
          fill="url(#rw-slogan-grad)"
          stroke="none"
        />
      </g>

      <!-- 能量流光：亮脉冲沿笔画巡航（外层主干一条、内层螺旋一条，交错出发）。
          每条双层描边（宽淡 + 窄亮）伪发光；纯 CSS stroke-dashoffset，可随 reduced-motion 静止。
          外层脉冲与主干同受斜切裁剪——脉冲穿过间隙处自然消失。 -->
      <g fill="none" stroke-linecap="round">
        <path
          class="rw-flow"
          clip-path="url(#rw-slogan-rclip)"
          d="M 130 366 L 168 242 C 192 168 254 148 306 148 C 358 148 384 182 380 222 C 376 262 338 288 286 300"
          stroke="#6FA9F7"
          stroke-opacity="0.28"
          stroke-width="18"
          stroke-dasharray="120 580"
        />
        <path
          class="rw-flow"
          clip-path="url(#rw-slogan-rclip)"
          d="M 130 366 L 168 242 C 192 168 254 148 306 148 C 358 148 384 182 380 222 C 376 262 338 288 286 300"
          stroke="#D6E6FC"
          stroke-opacity="0.95"
          stroke-width="7"
          stroke-dasharray="120 580"
        />
        <path
          class="rw-flow-leg"
          d="M 294 218 C 256 218 232 242 232 272 C 232 316 288 366 368 366 C 392 366 410 362 422 358"
          stroke="#6FA9F7"
          stroke-opacity="0.28"
          stroke-width="14"
          stroke-dasharray="80 340"
        />
        <path
          class="rw-flow-leg"
          d="M 294 218 C 256 218 232 242 232 272 C 232 316 288 366 368 366 C 392 366 410 362 422 358"
          stroke="#D6E6FC"
          stroke-opacity="0.95"
          stroke-width="6"
          stroke-dasharray="80 340"
        />
      </g>
    </g>

    <!-- 尾羽阵风：内层螺旋尾端周期性呼出一组速度线 -->
    <g class="rw-gust" opacity="0" transform="translate(430,356)">
      <path d="M0 0 H54" stroke="#4D94F5" stroke-opacity="0.75" stroke-width="5" stroke-linecap="round" fill="none" />
      <path d="M-12 18 H34" stroke="#1978F3" stroke-opacity="0.55" stroke-width="4" stroke-linecap="round" fill="none" />
      <path d="M8 -16 H46" stroke="#0450C2" stroke-opacity="0.45" stroke-width="4" stroke-linecap="round" fill="none" />
    </g>
  </svg>
</template>

<style scoped>
/* SVG 内嵌动效样式：rw- 前缀防碰撞；scoped 下 keyframes 由编译器改名，引用同步改写 */
.rw-ring1,
.rw-ring2,
.rw-orbit,
.rw-orbit2,
.rw-comet1,
.rw-comet2 {
  transform-box: view-box;
  transform-origin: 280px 250px;
}
.rw-ring1 {
  animation: rw-spin 48s linear infinite;
}
.rw-ring2 {
  animation: rw-spin 70s linear infinite reverse;
}
.rw-orbit {
  animation: rw-spin 14s linear infinite;
}
.rw-orbit2 {
  animation: rw-spin 22s linear infinite reverse;
}
.rw-comet1 {
  animation: rw-spin 9s linear infinite;
}
.rw-comet2 {
  animation: rw-spin 13s linear infinite reverse;
}
.rw-streak {
  animation: rw-drift 9s ease-in-out infinite alternate;
}
.rw-s2 {
  animation-duration: 12s;
  animation-delay: -4s;
}
.rw-s3 {
  animation-duration: 10s;
  animation-delay: -2s;
}
.rw-s4 {
  animation-duration: 13s;
  animation-delay: -6s;
}
.rw-glow {
  transform-box: view-box;
  transform-origin: 280px 250px;
  animation: rw-breathe 6s ease-in-out infinite;
}
.rw-flow {
  animation: rw-flow 4.8s linear infinite;
}
.rw-flow-leg {
  animation: rw-flow-leg 4.8s linear infinite;
  animation-delay: -2.4s;
}
.rw-gust {
  animation: rw-gust 5s ease-in-out infinite;
}
@keyframes rw-spin {
  to {
    transform: rotate(360deg);
  }
}
@keyframes rw-drift {
  from {
    transform: translateX(-16px);
  }
  to {
    transform: translateX(16px);
  }
}
@keyframes rw-breathe {
  0%,
  100% {
    transform: scale(1);
    opacity: 0.85;
  }
  50% {
    transform: scale(1.06);
    opacity: 1;
  }
}
@keyframes rw-flow {
  from {
    stroke-dashoffset: 700;
  }
  to {
    stroke-dashoffset: 0;
  }
}
@keyframes rw-flow-leg {
  from {
    stroke-dashoffset: 420;
  }
  to {
    stroke-dashoffset: 0;
  }
}
@keyframes rw-gust {
  0% {
    transform: translateX(0);
    opacity: 0;
  }
  12% {
    opacity: 0.9;
  }
  45% {
    transform: translateX(52px);
    opacity: 0;
  }
  100% {
    transform: translateX(52px);
    opacity: 0;
  }
}
@media (prefers-reduced-motion: reduce) {
  .rw-ring1,
  .rw-ring2,
  .rw-orbit,
  .rw-orbit2,
  .rw-comet1,
  .rw-comet2,
  .rw-streak,
  .rw-glow,
  .rw-flow,
  .rw-flow-leg,
  .rw-gust {
    animation: none;
  }
  .rw-gust {
    opacity: 0;
  }
}
</style>
