# Ferrous-Panel & FerrousX — Brand Identity Guide

> Pure Rust VPS Control Panel & High-Speed HTTP/2 Web Engine

## 1. Ý nghĩa biểu tượng (Symbol Anatomy)

Bộ nhận diện **Ferrous** được xây dựng theo ngôn ngữ **"Forged Hex-Core & Precision Control"**, loại bỏ hoàn toàn vòng răng cưa nhiều răng để tránh trùng lặp với biểu tượng Rust Foundation đồng thời tối ưu độ nét từ `16×16px` đến banner lớn:

1. **Khung Lục Giác Kim Loại Rèn (`#EA580C → #FB923C`)**: Biểu trưng cho tấm giáp sắt (*ferrum*) được gia công vát cạnh chính xác 30° — đại diện cho sự an toàn bộ nhớ (*Memory Safety*), độ bền hạ tầng và kiến trúc module.
2. **Khoang Lõi Slate Đậm (`#0F172A`)**: Tạo độ tương phản cao trên mọi nền, gợi liên tưởng tới môi trường terminal Linux hiện đại.
3. **Chữ F Cách Điệu + Nút Điều Khiển P (`Ferrous-Panel`)**: Hai thanh thép trắng vát 45° tạo nên chữ **F**, kết hợp khối nút cam `#F97316` bên dưới tạo thành hình khối ẩn **F + P**, thể hiện quyền kiểm soát trực tiếp VPS.
4. **Cặp Cánh Tốc Độ X (`FerrousX`)**: Dùng chung khung lục giác Slate nhưng viền ngoài đổi sang **Xanh Lam Điện `#0EA5E9 → #38BDF8`**, hai lưỡi vector giao cắt tạo chữ **X** tượng trưng cho thông lượng HTTP/1.1, HTTP/2 & TLS RCU reload tốc độ cao, neo giữ bởi lõi cam Ferrous `#EA580C`.

---

## 2. Bảng màu chuẩn (Color Palette & WCAG AA Compliance)

| Vai trò | Tên màu | HEX | RGB | Độ tương phản kiểm định |
| :--- | :--- | :--- | :--- | :--- |
| **Primary Brand** | Ferrous Oxide Orange | `#EA580C` | `234, 88, 12` | Accent chính, viền hex & nút hành động |
| **Primary Highlight** | Forge Amber | `#FB923C` | `251, 146, 60` | **7.9:1** trên `#0F172A` (WCAG AAA) |
| **Light-Mode Text Accent** | Deep Rust Copper | `#C2410C` | `194, 65, 12` | **5.1:1** trên `#FFFFFF` (WCAG AA) |
| **Interactive Accent** | Spark Orange | `#F97316` | `249, 115, 22` | Nút lõi monogram `P` & đường dẫn hoạt động |
| **FerrousX Accent** | Electric Stream Cyan | `#0EA5E9` | `14, 165, 233` | **7.8:1** (`#38BDF8` = **9.3:1**) trên `#0F172A` (WCAG AAA) |
| **FerrousX Light Accent** | Deep Telemetry Cyan | `#0284C7` | `2, 132, 199` | **4.6:1** trên `#FFFFFF` (WCAG AA) |
| **Dark Canvas / Core** | Forged Slate | `#0F172A` | `15, 23, 42` | **17.9:1** với `#F8FAFC` (WCAG AAA) |
| **Light Text / Pure White** | Titanium White | `#F8FAFC` | `248, 250, 252` | **17.9:1** trên `#0F172A` (WCAG AAA) |

---

## 3. Tỷ lệ, Vùng an toàn & Kích thước tối thiểu

- **Vùng an toàn (Clear Space)**: Giữ khoảng trống tối thiểu xung quanh logo bằng **25% chiều cao biểu tượng** (`0.25 × H`, tương đương `16px` quanh khung `64×64px`). Không đặt chữ, đường viền hoặc biểu tượng khác xâm phạm vùng này.
- **Kích thước tối thiểu (Minimum Size)**:
  - Biểu tượng đơn (*Icon / Favicon*): **16 × 16 px** (chỉ dùng file `favicon.svg` / `favicon.ico` đã tối ưu lưới).
  - Biểu tượng đầy đủ (*Standard Icon*): **24 × 24 px**.
  - Logo ngang (*Horizontal Lockup*): **chiều rộng tối thiểu 120 px**.
  - Logo xếp dọc (*Stacked Lockup*): **chiều rộng tối thiểu 96 px**.

---

## 4. Danh sách tệp trong bộ nhận diện (`branding/`)

| Tệp | Mục đích sử dụng |
| :--- | :--- |
| `ferrous-panel-icon.svg` | Biểu tượng chính nền trong suốt (`64×64` viewBox) |
| `ferrous-panel-icon-flat.svg` | Biểu tượng phẳng 100% không gradient (in ấn / terminal / render đơn giản) |
| `ferrous-panel-icon-mono-dark.svg` | Phiên bản đơn sắc `#0F172A` cho nền sáng & đóng dấu |
| `ferrous-panel-icon-mono-light.svg` | Phiên bản đơn sắc `#F8FAFC` cho nền tối |
| `ferrous-panel-logo-horizontal.svg` | Logo ngang chữ vectơ cho README, navbar, tài liệu |
| `ferrous-panel-logo-stacked.svg` | Logo xếp dọc trên nền tối cho Splash / About / Installer |
| `ferrous-panel-on-light.svg` | Bản hoàn chỉnh nền trắng `#FFFFFF` chuẩn WCAG AA |
| `ferrous-panel-on-dark.svg` | Bản hoàn chỉnh nền tối `#0F172A` chuẩn WCAG AAA |
| `ferrousx-icon.svg` | Biểu tượng FerrousX Web Engine (`#0EA5E9`) |
| `ferrousx-logo-horizontal.svg` | Logo ngang FerrousX |
| `favicon.svg` / `favicon.ico` | Favicon tối ưu `16×16`, `32×32`, `48×48` |
| `apple-touch-icon.png` | Biểu tượng iOS Home Screen (`180×180px`) |
| `og-image.png` | Banner OpenGraph mạng xã hội / GitHub (`1200×630px`) |
| `preview.html` | Trang duyệt trực quan toàn bộ biến thể & so sánh Phương án A vs B |

---

## 5. Những việc KHÔNG được làm (Brand Don'ts)

1. **KHÔNG** thay khung lục giác thành bánh răng nhiều răng giống logo chính thức của Rust Foundation.
2. **KHÔNG** kéo giãn, bóp méo tỷ lệ `aspect-ratio` hoặc xoay nghiêng biểu tượng lục giác.
3. **KHÔNG** thêm `drop-shadow`, `filter: blur`, phát sáng neon (`box-shadow` rực) lên file SVG gốc.
4. **KHÔNG** dùng gradient quá 1 cặp màu trên cùng một mảng hình, và không dùng cam sáng `#FB923C` cho chữ nhỏ trên nền trắng `#FFFFFF` (bắt buộc dùng `#C2410C` trên nền sáng để đạt WCAG AA).
5. **KHÔNG** dùng font ngoài (Google Fonts/CDN) bên trong SVG logo — mọi chữ trong bộ logo đã được xuất thành đường vector (`<path>`).
