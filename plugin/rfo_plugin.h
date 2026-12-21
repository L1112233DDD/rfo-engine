/*
 * rfo_plugin.h — C ABI between rfo_bridge.dll and your game-side function layer.
 *
 * Implement these exports in your DLL. The bridge loads it at runtime via
 * LoadLibraryA + GetProcAddress; no compile-time link, no modification to the
 * game files. Everything crossing the boundary is plain C data (repr(C)).
 *
 * Return convention: 1 = ok, 0 = not available this tick (never crash the host).
 */

#ifndef RFO_PLUGIN_H
#define RFO_PLUGIN_H

#ifdef __cplusplus
extern "C" {
#endif

#define RFO_PLUGIN_ABI_VERSION 1u

typedef struct RfoVec3 {
    float x;
    float y;
    float z;
} RfoVec3;

typedef struct RfoLocalState {
    RfoVec3 pos;
    float heading;      /* radians or degrees — keep it consistent on both sides */
    float health;       /* 0..100 */
    unsigned char in_vehicle;
    unsigned char aiming;
    unsigned char on_foot;
    unsigned char reserved;
} RfoLocalState;

typedef struct RfoRemoteState {
    unsigned long long net_id;
    RfoVec3 pos;
    float heading;
    float health;
    unsigned char in_vehicle;
    unsigned char aiming;
    unsigned char on_foot;
    unsigned char reserved;
} RfoRemoteState;

typedef struct RfoEntityView {
    unsigned long long net_id;      /* server-assigned, stable across the network */
    unsigned char kind;             /* 0 = player, 1 = npc, 2 = vehicle */
    unsigned char reserved[7];
    RfoVec3 pos;
    float heading;
    float health;
} RfoEntityView;

/* Lifecycle */
unsigned int rfo_plugin_version(void);                 /* must return RFO_PLUGIN_ABI_VERSION */
unsigned char rfo_plugin_init(void);                   /* resolve your offsets/patterns here */
void rfo_plugin_shutdown(void);

/* Local player: your function reads the game and fills out. */
unsigned char rfo_get_local_state(RfoLocalState *out);

/* Remote players: your function writes the transform into the mirrored ped. */
void rfo_set_remote_state(const RfoRemoteState *state);

/* Replicated entities owned by the server. */
void rfo_spawn_entity(const RfoEntityView *entity);
void rfo_set_entity_state(const RfoEntityView *entity);
void rfo_despawn_entity(unsigned long long net_id);

/* Events: game -> network (you call these from your hooks), network -> game (bridge calls this). */
void rfo_game_event(unsigned int event_id, const unsigned char *payload, unsigned int len);
void rfo_deliver_event(unsigned int event_id, const unsigned char *payload, unsigned int len);

/* Called once per bridge tick so your animations/interpolation can advance. */
void rfo_on_tick(unsigned int tick);

#ifdef __cplusplus
}
#endif

#endif /* RFO_PLUGIN_H */
