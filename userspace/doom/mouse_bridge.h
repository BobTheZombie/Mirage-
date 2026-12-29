/* SPDX-License-Identifier: GPL-2.0-or-later
 * Mirage relative pointer -> engine-tick bridge. No game data or assets.
 */
#ifndef MIRAGE_MOUSE_BRIDGE_H
#define MIRAGE_MOUSE_BRIDGE_H
struct mouse_bridge {
    int dx,dy; unsigned current,latched,reported;
};
static inline int mouse_clamp(int v) {return v>2048?2048:v< -2048?-2048:v;}
static inline void mouse_sample(struct mouse_bridge *m,unsigned buttons,int dx,int dy) {
    buttons&=7;
    /* A press and release between two game ticks still gets one pressed
     * tick, followed by release. Never latch a previously reported hold. */
    m->latched|=buttons&~m->current&~m->reported;
    m->current=buttons;
    m->dx=mouse_clamp(m->dx+dx);m->dy=mouse_clamp(m->dy+dy);
}
static inline void mouse_resync(struct mouse_bridge *m) {
    m->current=m->latched=0;m->dx=m->dy=0;
}
static inline int mouse_tick(struct mouse_bridge *m,int *buttons,int *dx,int *dy) {
    unsigned mask=m->current|m->latched;
    int changed=mask!=m->reported||m->dx||m->dy;
    *buttons=(int)mask;*dx=m->dx;*dy=-m->dy; // engine Y up
    m->reported=mask;m->latched=0;m->dx=m->dy=0;return changed;
}
#endif
