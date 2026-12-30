// C API embarquée pour RetroPlayer : rendu continu d'un module zxtune.
#include "core/additional_files_resolve.h"
#include "core/parameters.h"
#include "core/plugin_attrs.h"
#include "core/service.h"
#include "binary/container_factories.h"
#include "error.h"
#include "module/additional_files.h"
#include "module/attributes.h"
#include "module/holder.h"
#include "module/players/pipeline.h"
#include "module/renderer.h"
#include "parameters/container.h"
#include "parameters/merged_accessor.h"
#include "parameters/value.h"
#include "sound/parameters.h"
#include "string_view.h"

#include <cstdlib>
#include <cstring>
#include <fstream>
#include <mutex>
#include <string>
#include <vector>

#define ZX_EXPORT extern "C" __attribute__((visibility("default")))

namespace
{
  Parameters::Container::Ptr GlobalOptions()
  {
    static const auto instance = Parameters::Container::Create();
    return instance;
  }

  const ZXTune::Service& GetService()
  {
    static const auto instance = ZXTune::Service::Create(GlobalOptions());
    return *instance;
  }

  thread_local std::string LastError;

  void SetError(const std::string& msg)
  {
    LastError = msg;
  }

  Binary::Container::Ptr ReadFile(const std::string& path)
  {
    std::ifstream in(path, std::ios::binary);
    if (!in)
    {
      throw Error(THIS_LINE, "Failed to open file");
    }
    std::vector<uint8_t> data((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    if (data.empty())
    {
      throw Error(THIS_LINE, "Empty file");
    }
    return Binary::CreateContainer(Binary::View(data.data(), data.size()));
  }

  std::string DirName(const std::string& path)
  {
    const auto pos = path.find_last_of('/');
    return pos == std::string::npos ? std::string() : path.substr(0, pos + 1);
  }

  class DirFiles : public Module::AdditionalFilesSource
  {
  public:
    explicit DirFiles(std::string dir)
      : Dir(std::move(dir))
    {}

    Binary::Container::Ptr Get(StringView name) const override
    {
      return ReadFile(Dir + String(name));
    }

  private:
    const std::string Dir;
  };

  int64_t DurationOf(const Module::Holder& holder)
  {
    return holder.GetModuleInformation().Duration.CastTo<Time::Millisecond>().Get();
  }
}

struct ZxModule
{
  Module::Holder::Ptr holder;
};

struct ZxPlayer
{
  Parameters::Container::Ptr local;
  Module::Renderer::Ptr renderer;
  std::mutex lock;
  Sound::Chunk buf;
  std::size_t bufPos = 0;
};

ZX_EXPORT const char* zx_error(void)
{
  return LastError.c_str();
}

ZX_EXPORT ZxModule* zx_open_file(const char* path, const char* subpath)
{
  try
  {
    std::string p(path ? path : "");
    const std::string dir = DirName(p);
    auto data = ReadFile(p);
    auto result = GetService().OpenModule(std::move(data), StringView(subpath ? subpath : ""));
    if (const auto* files = dynamic_cast<const Module::AdditionalFiles*>(result.first.get()))
    {
      DirFiles source(dir);
      Module::ResolveAdditionalFiles(source, *files);
    }
    auto* module = new ZxModule{std::move(result.first)};
    return module;
  }
  catch (const Error& e)
  {
    SetError(e.ToString());
  }
  catch (const std::exception& e)
  {
    SetError(e.what());
  }
  catch (...)
  {
    SetError("unknown zxtune failure");
  }
  return nullptr;
}

ZX_EXPORT void zx_module_free(ZxModule* module)
{
  delete module;
}

ZX_EXPORT int64_t zx_module_duration_ms(const ZxModule* module)
{
  return module ? DurationOf(*module->holder) : 0;
}

ZX_EXPORT int64_t zx_module_loop_duration_ms(const ZxModule* module)
{
  return module ? module->holder->GetModuleInformation().LoopDuration.CastTo<Time::Millisecond>().Get() : 0;
}

ZX_EXPORT const char* zx_module_property(const ZxModule* module, const char* name)
{
  if (!module || !name)
  {
    return nullptr;
  }
  try
  {
    const auto val = Parameters::GetString(*module->holder->GetModuleProperties(), Parameters::Identifier(name));
    if (val.empty())
    {
      return nullptr;
    }
    return strdup(val.c_str());
  }
  catch (...)
  {
    return nullptr;
  }
}

ZX_EXPORT void zx_free(char* ptr)
{
  std::free(ptr);
}

ZX_EXPORT ZxPlayer* zx_player_new(const ZxModule* module, uint32_t rate)
{
  if (!module)
  {
    return nullptr;
  }
  try
  {
    auto local = Parameters::Container::Create();
    // Boucle infinie par défaut : le moteur ne s'arrête ni ne fadera jamais.
    Parameters::Set<Parameters::ZXTune::Sound::Looped>(*local, true);
    auto params = Parameters::CreateMergedAccessor(local, GlobalOptions());
    auto renderer = Module::CreatePipelinedRenderer(*module->holder, rate, std::move(params));
    return new ZxPlayer{std::move(local), std::move(renderer), {}, {}, 0};
  }
  catch (const Error& e)
  {
    SetError(e.ToString());
  }
  catch (const std::exception& e)
  {
    SetError(e.what());
  }
  catch (...)
  {
    SetError("unknown zxtune failure");
  }
  return nullptr;
}

ZX_EXPORT void zx_player_free(ZxPlayer* player)
{
  delete player;
}

ZX_EXPORT void zx_player_seek(ZxPlayer* player, int64_t ms)
{
  if (!player)
  {
    return;
  }
  const std::lock_guard lock(player->lock);
  player->renderer->SetPosition(Time::Instant<Time::Millisecond>(static_cast<uint_t>(ms < 0 ? 0 : ms)));
  player->buf.clear();
  player->bufPos = 0;
}

ZX_EXPORT void zx_player_set_looped(ZxPlayer* player, int on)
{
  if (!player)
  {
    return;
  }
  const std::lock_guard lock(player->lock);
  Parameters::Set<Parameters::ZXTune::Sound::Looped>(*player->local, on != 0);
}

// Masque de canaux (bit N à 1 = canal N coupé), au format zxtune
// `ChannelsMask` : le renderer l'applique au tick suivant, sans reset.
ZX_EXPORT void zx_player_set_channels_mask(ZxPlayer* player, uint64_t mask)
{
  if (!player)
  {
    return;
  }
  const std::lock_guard lock(player->lock);
  Parameters::Set<Parameters::ZXTune::Core::ChannelsMask>(*player->local, mask);
}

ZX_EXPORT void zx_player_set_int(ZxPlayer* player, const char* key, int64_t val)
{
  if (!player || !key)
  {
    return;
  }
  const std::lock_guard lock(player->lock);
  player->local->SetValue(Parameters::Identifier(key), static_cast<Parameters::IntType>(val));
}

// Remplit `frames` trames stéréo (frames*2 int16). Renvoie le nombre de trames
// produites (0 = fin du morceau, -1 = erreur).
ZX_EXPORT int zx_player_render(ZxPlayer* player, int frames, int16_t* out)
{
  if (!player || frames <= 0 || !out)
  {
    return -1;
  }
  try
  {
    const std::lock_guard lock(player->lock);
    int done = 0;
    while (done < frames)
    {
      if (player->bufPos < player->buf.size())
      {
        const std::size_t avail = player->buf.size() - player->bufPos;
        const std::size_t take = std::min<std::size_t>(avail, static_cast<std::size_t>(frames - done));
        std::memcpy(out + done * 2, &player->buf[player->bufPos], take * sizeof(Sound::Sample));
        player->bufPos += take;
        done += static_cast<int>(take);
        continue;
      }
      auto chunk = player->renderer->Render();
      if (chunk.empty())
      {
        break;
      }
      player->buf = std::move(chunk);
      player->bufPos = 0;
    }
    return done;
  }
  catch (const Error& e)
  {
    SetError(e.ToString());
  }
  catch (const std::exception& e)
  {
    SetError(e.what());
  }
  catch (...)
  {
    SetError("unknown zxtune failure");
  }
  return -1;
}
