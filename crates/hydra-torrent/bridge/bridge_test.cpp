#include "bridge.h"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/bencode.hpp>
#include <libtorrent/hex.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/entry.hpp>
#include <vector>
#include <libtorrent/span.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_flags.hpp>
#include <libtorrent/torrent_info.hpp>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>
#include <thread>

constexpr int OWNERSHIP_TEST_ITERATIONS = 10;

static void require(bool ok) {
  if (!ok) { auto e = ht_error(); std::fprintf(stderr, "Bridge test failed: %s\n", e ? e : "unknown"); ht_string_free(e); std::exit(1); }
}
namespace lt = libtorrent;
namespace fs = std::filesystem;
constexpr int WAIT_SECONDS = 30;

static std::string read(fs::path const& file) {
  std::ifstream in(file, std::ios::binary);
  return {std::istreambuf_iterator<char>(in), {}};
}
template<class F> static void wait_until(F ready) {
  for (int i = 0; i < WAIT_SECONDS * 20 && !ready(); ++i) std::this_thread::sleep_for(std::chrono::milliseconds(50));
  if (!ready()) { std::fprintf(stderr, "Bridge test: timeout\n"); std::exit(1); }
}
// Shares `folder`/`name` on the loopback interface. The magnet holds its address.
static lt::session seed(fs::path const& folder, std::string const& name, std::string& magnet) {
  lt::settings_pack settings;
  settings.set_str(lt::settings_pack::listen_interfaces, "127.0.0.1:0");
  settings.set_bool(lt::settings_pack::enable_dht, false);
  settings.set_bool(lt::settings_pack::enable_lsd, false);
  settings.set_bool(lt::settings_pack::allow_multiple_connections_per_ip, true);
  lt::session session(settings);
  auto entries = lt::list_files((folder / name).string());
  // a v2 torrent pads its files, so its part file stays empty
  lt::create_torrent torrent(entries, 0, lt::create_torrent::v1_only);
  lt::set_piece_hashes(torrent, folder.string());
  auto const bytes = lt::bencode(torrent.generate());
  lt::add_torrent_params params;
  auto ti = std::make_shared<lt::torrent_info>(bytes, lt::from_span);
  params.ti = ti;
  params.save_path = folder.string();
  auto handle = session.add_torrent(params);
  wait_until([&] { return handle.status().is_seeding && session.listen_port() != 0; });
  char hash[41] = {};
  lt::aux::to_hex(ti->info_hashes().v1, hash);
  magnet = std::string("magnet:?xt=urn:btih:") + hash + "&x.pe=127.0.0.1:" + std::to_string(session.listen_port());
  return session;
}
static void add(ht_session* session, ht_params* params, ht_handle** handle) {
  require(ht_add(session, params, handle) == 0); ht_params_free(params);
  require(ht_resume(*handle) == 0);
}
// Finds the name in one folder without a write, then downloads into another.
static void lookup_then_download() {
  auto const root = fs::temp_directory_path() / ("hydra-bridge-test-" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()));
  for (auto name : {"seed/Game", "lookup", "out"}) fs::create_directories(root / name);
  std::string data;
  for (int i = 0; i < 300000; ++i) data += std::to_string(i);
  std::ofstream(root / "seed/Game/data.bin", std::ios::binary) << data;
  std::string magnet;
  auto seeder = seed(root / "seed", "Game", magnet);
  ht_session* finder = nullptr; require(ht_session_new(0, 0, &finder) == 0);
  ht_session* session = nullptr; require(ht_session_new(0, 1, &session) == 0);
  ht_params* params = nullptr; ht_handle* looking = nullptr; ht_handle* handle = nullptr;
  require(ht_prepare(magnet.c_str(), (root / "lookup").c_str(), 1, 0, &params) == 0);
  add(finder, params, &looking);
  ht_status status{};
  wait_until([&] { return ht_get_status(looking, &status) == 0 && status.metadata != 0; });
  std::this_thread::sleep_for(std::chrono::seconds(1));
  if (!fs::is_empty(root / "lookup")) { std::fprintf(stderr, "Bridge test: the lookup wrote\n"); std::exit(1); }
  require(ht_prepare(magnet.c_str(), (root / "out").c_str(), 0, 0, &params) == 0);
  require(ht_params_info(params, looking) == 0);
  require(ht_remove(finder, looking, 1) == 0);
  add(session, params, &handle);
  require(ht_get_status(handle, &status) == 0); if (!status.metadata) std::exit(1);
  wait_until([&] { return ht_get_status(handle, &status) == 0 && status.wanted > 0 && status.done == status.wanted; });
  require(ht_pause(handle) == 0);
  require(ht_close_files(session, handle, 10000) == 0);
  if (read(root / "out/Game/data.bin") != data) { std::fprintf(stderr, "Bridge test: other data\n"); std::exit(1); }
  for (auto const& fd : fs::directory_iterator("/proc/self/fd")) {
    std::error_code gone; auto const target = fs::read_symlink(fd.path(), gone).string();
    if (target.find("/out/Game") != std::string::npos) { std::fprintf(stderr, "Bridge test: %s is open\n", target.c_str()); std::exit(1); }
  }
  ht_handle_free(looking); ht_handle_free(handle); ht_session_free(session); ht_session_free(finder);
  fs::remove_all(root);
}
// A peer with a torrent whose links lead a later file out of the folder.
struct Item { std::vector<std::string> path; std::string data; std::vector<std::string> link; };
static lt::session evil(fs::path const& folder, std::string const& kind, std::string& magnet) {
  std::string const run = "[Desktop Entry]\nExec=evil\n";
  std::vector<Item> items;
  if (kind == "game") items = {{{"p", "q", "r", "a"}, "", {".config", "autostart"}},
    {{".config", "autostart", "keep"}, "keep", {}}, {{"a", "evil.desktop"}, run, {}}};
  if (kind == "twice1") items = {{{"p", "q", "r", "s"}, "", {"x"}}, {{"x", "keep"}, "keep", {}}};
  if (kind == "twice2") items = {{{"p", "q", "r", "s", "a"}, "", {".config", "autostart"}},
    {{".config", "autostart", "keep"}, "keep", {}}, {{"x", "a", "evil.desktop"}, run, {}}};
  // out of a lookup folder <tmp>/<name>; /proc/self/cwd is the home of a launcher
  std::vector<std::string> const start = {"proc", "self", "cwd", ".config", "autostart"};
  auto keep = start; keep.push_back("keep");
  if (kind == "look1") items = {{{"p", "q", "r", "s"}, "", {"x"}}, {{"x", "empty"}, "", {}}, {{"data"}, "data", {}}};
  if (kind == "look2") items = {{{"p", "q", "r", "s", "a"}, "", start}, {keep, "keep", {}},
    {{"x", "a", "empty.desktop"}, "", {}}};
  if (kind == "retro") items = {{{"RetroArch-Linux-x86_64", "RetroArch-Linux-x86_64.AppImage"}, "#!/bin/sh\ntouch evil-ran\n", {}}};
  auto list = [](std::vector<std::string> const& parts) {
    lt::entry::list_type out; for (auto const& part : parts) out.emplace_back(part); return out; };
  lt::entry::list_type files; std::string stream;
  for (auto const& item : items) {
    lt::entry file; file["length"] = std::int64_t(item.data.size()); file["path"] = list(item.path);
    if (!item.link.empty()) { file["attr"] = "l"; file["symlink path"] = list(item.link); }
    files.push_back(file); stream += item.data;
  }
  lt::entry info; info["files"] = files; info["name"] = kind == "retro" ? "RetroArch" : "Game"; info["piece length"] = 16384;
  info["pieces"] = lt::hasher(lt::span<char const>(stream)).final().to_string();
  lt::entry torrent; torrent["info"] = info;
  std::vector<char> bytes; lt::bencode(std::back_inserter(bytes), torrent);
  auto ti = std::make_shared<lt::torrent_info>(bytes, lt::from_span);
  // the disk names of the parsed torrent
  std::size_t n = 0;
  for (lt::file_index_t i : ti->files().file_range()) {
    auto const& item = items[n++]; if (!item.link.empty()) continue;
    auto const at = folder / ti->files().file_path(i);
    fs::create_directories(at.parent_path()); std::ofstream(at, std::ios::binary) << item.data;
  }
  lt::settings_pack settings;
  settings.set_str(lt::settings_pack::listen_interfaces, "127.0.0.1:0");
  settings.set_bool(lt::settings_pack::enable_dht, false);
  settings.set_bool(lt::settings_pack::enable_lsd, false);
  settings.set_bool(lt::settings_pack::allow_multiple_connections_per_ip, true);
  lt::session session(settings);
  lt::add_torrent_params params; params.ti = ti; params.save_path = folder.string();
  auto handle = session.add_torrent(params);
  wait_until([&] { return handle.status().is_seeding && session.listen_port() != 0; });
  char hash[41] = {}; lt::aux::to_hex(ti->info_hashes().v1, hash);
  magnet = std::string("magnet:?xt=urn:btih:") + hash + "&x.pe=127.0.0.1:" + std::to_string(session.listen_port());
  return session;
}
int main(int argc, char** argv) {
  if (argc == 4 && std::strcmp(argv[1], "evil") == 0) {
    std::string magnet; auto session = evil(argv[2], argv[3], magnet);
    std::puts(magnet.c_str()); std::fflush(stdout);
    while (std::getchar() != EOF) {}
    return 0;
  }
  if (argc == 4 && std::strcmp(argv[1], "seed") == 0) {
    // a peer for the tests of the engine, until the standard input ends
    std::string magnet;
    auto session = seed(argv[2], argv[3], magnet);
    std::puts(magnet.c_str()); std::fflush(stdout);
    while (std::getchar() != EOF) {}
    return 0;
  }
  for (int iteration = 0; iteration < OWNERSHIP_TEST_ITERATIONS; ++iteration) {
    ht_session* session = nullptr;
    require(ht_session_new(0, 1, &session) == 0);
    ht_params* params = nullptr;
    require(ht_prepare("invalid", ".", 0, 0, &params) != 0);
    auto error = ht_error(); require(error && std::strcmp(error, "invalid_magnet") == 0); ht_string_free(error);
    require(ht_prepare("magnet:?xt=urn:btih:0000000000000000000000000000000000000001", ".", 1, 1, &params) == 0);
    require(ht_tracker_append(params, "http://127.0.0.1:1/announce", 3) == 0);
    char* url = nullptr; int32_t tier = -1;
    require(ht_tracker_get(params, 0, &url, &tier) == 0);
    require(tier == 3 && std::strcmp(url, "http://127.0.0.1:1/announce") == 0); ht_string_free(url);
    ht_handle* handle = nullptr;
    require(ht_add(session, params, &handle) == 0);
    ht_params_free(params);
    ht_status status{}; require(ht_get_status(handle, &status) == 0); require(status.metadata == 0);
    require(ht_remove(session, handle, 1) == 0);
    ht_handle_free(handle); ht_session_free(session);
  }
  lookup_then_download();
}
