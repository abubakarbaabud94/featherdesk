<p align="center"><img src="assets/logo-256.png" width="128" height="128" alt="logo featherdesk: bulu putih di atas kotak biru-toska"></p>

# featherdesk

[English](README.md) · **Bahasa Indonesia**

[![CI](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml/badge.svg)](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml)

Remote desktop untuk Windows yang ringan dan open source, ditulis dengan Rust, untuk
bantuan yang selalu didampingi. Orang yang dibantu menjalankan satu exe kecil lalu
mengeklik **Izinkan**; orang yang membantu bisa melihat dan mengendalikan layarnya.
Tanpa instalasi, tanpa layanan latar belakang, dan terenkripsi end-to-end.

**Status: v0.1.0.** Ketujuh bagian yang direncanakan sudah selesai. Hanya untuk
Windows 10 dan 11.

Seberapa ringan, diukur di satu PC (kolom "Memori" di Task Manager):

| | Menunggu | Selama sesi 1080p |
|---|---|---|
| `featherdesk-client.exe`, orang yang dibantu | 2,2 MB | 86 MB |
| `featherdesk.exe`, orang yang membantu | 2,3 MB | 69 MB |
| `featherdesk-server` | 1,3 MB | di bawah 2 MB |

Exe klien sekitar 2,6 MB. Sebagian besar memori selama sesi dipakai encoder dan decoder
video kartu grafis, yang hanya ada selama sesi berjalan.

## Mendapatkan featherdesk

featherdesk butuh server yang bisa dijangkau kedua PC, dan tidak ada server publik:
siapa pun yang menawarkan bantuan menjalankan servernya sendiri (`docs/self-host.md`,
satu program di VPS kecil). Karena itu, zip rilis di GitHub tidak berisi server bawaan.
Ada dua cara memakainya:

- **Bagikan salinan yang dibuat untuk server Anda** (disarankan). Di PC yang ada Rust,
  jalankan `.\scripts\release.ps1 -Server <host:port> -Fingerprint <64 hex>`. Salinan
  itu langsung menemukan server Anda saat diklik dua kali, seperti dijelaskan di bawah.
- **Jalankan exe rilis dari terminal**, dengan menyebut servernya setiap kali:
  ```powershell
  .\featherdesk-client.exe --server <host:port> --server-fingerprint <64 hex>
  .\featherdesk.exe --server <host:port> --server-fingerprint <64 hex>
  ```

Jika dijalankan tanpa server, exe akan memberi tahu lewat kotak pesan lalu keluar.

## Untuk orang yang dibantu

1. Jalankan `featherdesk-client.exe`. Tidak ada yang diinstal.
2. Muncul kode seperti `123 456 789 · K7QX`. Bacakan kode itu kepada orang yang
   membantu Anda, misalnya lewat telepon.
3. Sebuah jendela menanyakan apakah orang itu boleh masuk. Jendela itu menampilkan nama
   dan foto GitHub-nya serta umur akunnya. **Klik Izinkan hanya untuk orang yang Anda
   kenal.** **Tolak** berarti tidak; **Laporkan** berarti tidak, sekaligus memberi tahu
   pemilik server.
4. Selama tersambung, jendela kecil bertuliskan "@nama sedang melihat layar Anda".
   **Hentikan** langsung mengakhirinya; menutup jendela juga.

Setiap sesi butuh **Izinkan** yang baru. Tidak ada yang bisa tersambung selama jendela
ditutup.

Jendela memakai bahasa Inggris atau Indonesia, mengikuti bahasa tampilan Windows.
Untuk memilih sendiri, atur `FEATHERDESK_LANG=en` atau `FEATHERDESK_LANG=id`.

## Untuk orang yang membantu

Aplikasi untuk orang yang membantu saat ini hanya berbahasa Inggris.

1. Jalankan `featherdesk.exe`. Pertama kali, aplikasi menampilkan kode untuk dimasukkan
   di github.com/login/device: masuklah di sana dengan akun GitHub Anda. Anda tetap
   masuk, terenkripsi untuk pengguna Windows Anda, sampai Anda menjalankan
   `featherdesk.exe --logout`.
2. Ketik kode yang Anda terima lalu tekan **Connect**. Setelah mereka mengeklik
   **Izinkan**, layar mereka muncul; mouse dan keyboard Anda mengendalikannya selama
   jendela itu aktif.
3. Menu jendela (klik ikon di kiri atas) berisi:
   - **Send Win key and Alt+Tab**, untuk mengirim tombol-tombol itu ke PC mereka, bukan
     ke PC Anda;
   - daftar monitor mereka, jika mereka punya lebih dari satu: pilih yang ingin dilihat.

## "Windows protected your PC"

Exe-nya belum ditandatangani (code-signed), jadi Windows SmartScreen mungkin
menghentikannya saat pertama kali dijalankan. Klik **More info**, lalu **Run anyway**.
Sebagian antivirus juga menandai aplikasi remote desktop secara umum.

Untuk memastikan salinan Anda sama dengan yang dirilis, bandingkan checksum-nya dengan
checksum yang diterbitkan bersama rilis, bukan dengan salinan di dalam zip. Di
PowerShell: `Get-FileHash featherdesk-client.exe`.

## Cara kerjanya

Kedua aplikasi bertemu lewat server kecil berdasarkan kode sesi. Server tidak pernah
melihat empat karakter terakhir kode: karakter itu dicocokkan langsung antara kedua
aplikasi (SPAKE2), sehingga server tidak bisa menyambungkan siapa pun ke siapa pun.
Setelah itu layar, mouse, dan keyboard lewat koneksi QUIC terenkripsi antara kedua PC:
- langsung, jika kedua PC bisa saling menjangkau (UDP hole punching melewati router
  rumah);
- jika tidak, lewat relay server, yang hanya meneruskan paket terenkripsi;
- di jaringan yang memblokir UDP, di dalam koneksi TLS ke port TCP 443 server.

Bitrate video menyesuaikan dengan koneksi.

Desain: `docs/superpowers/specs/` (berbahasa Inggris).

## Server Anda sendiri

Siapa pun bisa menjalankan server: satu program dan satu file konfigurasi.
`docs/self-host.md` (berbahasa Inggris) menjelaskan VPS, aplikasi OAuth GitHub,
systemd, dan cara membuat aplikasi untuk server Anda dengan `scripts\release.ps1`.

## Pengamanan

Server bisa bersifat publik, jadi server menangkal penyalahgunaan tanpa melihat isi
apa pun:
- Akun GitHub yang berumur kurang dari 30 hari tidak bisa masuk.
- Setiap akun punya batas harian untuk jumlah permintaan dan menit sesi lewat relay.
- Login dan tunnel TCP dibatasi per alamat IP.
- Server mencatat satu baris per permintaan (siapa, kapan, bagaimana berakhir, berapa
  lama, lewat jalur apa; tidak pernah layar atau input) dan menyimpannya 90 hari.

Tombol **Laporkan** di klien sampai ke orang yang menjalankan server, yang bisa memblokir
akun dari command line: `featherdesk-server --config <file> block <user>`. Lihat
`docs/dev/admin.md`.

## Keterbatasan

- **Satu monitor dalam satu waktu.** Orang yang membantu memilihnya di menu jendela.
  Hanya monitor yang tersambung ke kartu grafis utama yang terdaftar; di sebagian laptop
  dengan dua kartu grafis, monitor eksternal di kartu kedua belum bisa dilihat.
- **Hanya IPv4.** Dua jaringan yang berbeda butuh server yang bisa dijangkau keduanya.
- **Port UDP relay.** Jaringan yang mengizinkan UDP ke server tetapi memblokir port UDP
  relay belum terdeteksi: sesi gagal jika tidak ada jalur langsung. Di jaringan yang
  memblokir UDP sepenuhnya, semuanya lewat TCP 443. Itu berfungsi, tetapi dengan jeda
  lebih besar.
- **Jendela administrator.** Windows tidak mengizinkan program biasa mengetik atau
  mengeklik di jendela yang berjalan sebagai administrator (Task Manager, installer);
  judul jendela orang yang membantu lalu menampilkan "input blocked". Orang yang dibantu
  bisa menekan **Jalankan sebagai admin** dan menyetujui permintaannya. Salinan yang
  berjalan sebagai admin menampilkan kode baru, yang dimasukkan lagi oleh orang yang
  membantu.
- **Permintaan UAC dan Ctrl+Alt+Del** berjalan di secure desktop. Keduanya tidak bisa
  dilihat atau dikendalikan; orang yang dibantu yang menjawabnya.
- **Tombol Win dan Alt+Tab** bekerja di PC orang yang membantu sendiri, kecuali "Send Win
  key and Alt+Tab" dicentang. Jika tidak dicentang, menekan Alt saja tetap sampai ke PC
  lain dan bisa menyorot bilah menu aplikasi; tekan Esc di sana.
- Tidak ada transfer file, suara, clipboard, atau akses tanpa pendamping: featherdesk
  hanya melakukan satu hal.

## Membangun dari kode sumber

```powershell
cargo build --release
```

Hasil build ini tidak berisi server bawaan. Jalankan dengan
`--server <host:port> --server-fingerprint <64 hex>`, atau atur `FEATHERDESK_SERVER` dan
`FEATHERDESK_SERVER_FINGERPRINT` saat build, seperti yang dilakukan
`scripts\release.ps1`. Keduanya harus bersamaan: isi keduanya atau tidak sama sekali.

Tes: `cargo test --workspace --features featherdesk-server/fake-github`. Skrip
end-to-end di `scripts\` menjalankan semuanya di satu PC (`docs/dev/session-test.md`).
GitHub Actions menjalankan build dan tes di setiap push dan pull request.

Berlisensi MIT atau Apache-2.0, sesuai pilihan Anda. Logonya (`assets/logo.svg`) adalah
karya asli dengan lisensi yang sama.
