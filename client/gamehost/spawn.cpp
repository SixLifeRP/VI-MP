#include "spawn.h"
#include "../host/host.h"

namespace vimp::gamehost {

SpawnResult spawn_entity(const SpawnRequest& request, EntityRef initial) {
    const auto& p = request.position;
    const Vector3 pos{p.x, p.y, p.z, p.w};
    Entity made{initial.first, initial.second};
    BOOL status = FALSE;
    switch (request.kind) {
    case SpawnKind::object:  status = host::spawnObject(request.model, pos, &made); break;
    case SpawnKind::ped:     status = host::spawnPed(request.model, pos, request.heading, &made); break;
    case SpawnKind::vehicle: status = host::spawnVehicle(request.model, pos, request.heading, &made); break;
    }
    return {status, {made.a, made.b}};
}

std::uint32_t spawn_begin(const SpawnRequest& request) {
    const auto& p = request.position;
    const auto kind = request.kind == SpawnKind::object ? host::SpawnKind::object
                      : request.kind == SpawnKind::ped  ? host::SpawnKind::ped
                                                        : host::SpawnKind::vehicle;
    return host::spawnBegin(kind, request.model, Vector3{p.x, p.y, p.z, p.w}, request.heading);
}

SpawnState spawn_poll(std::uint32_t handle, EntityRef& entity) {
    Entity made{};
    const int r = host::spawnPoll(handle, &made);
    if (r > 0) entity = {made.a, made.b};
    return r > 0 ? SpawnState::made : r < 0 ? SpawnState::refused : SpawnState::making;
}

void spawn_abandon(std::uint32_t handle) { host::spawnAbandon(handle); }

bool spawn_late(SpawnKind& kind, EntityRef& entity) {
    host::SpawnKind k{};
    Entity made{};
    if (!host::spawnLate(&k, &made)) return false;
    kind = k == host::SpawnKind::object ? SpawnKind::object : k == host::SpawnKind::ped ? SpawnKind::ped : SpawnKind::vehicle;
    entity = {made.a, made.b};
    return true;
}

} // namespace vimp::gamehost
