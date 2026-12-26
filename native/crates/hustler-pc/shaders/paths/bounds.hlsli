// The buffer of the paths ("world"), whatever address a program works out. It is bound by nothing but its own
// address, so the card does not hold a program to its end: one wrong word read out of it and taken for a place
// led to memory that is not there, and the card was lost with the game. What lies past the end is the end here.
// Included behind the line that binds the buffer as "worldBytes".
struct World
{
    uint Load(uint at) { return worldBytes.Load(min(at, OFF_END - 4u)); }
    uint2 Load2(uint at) { return worldBytes.Load2(min(at, OFF_END - 8u)); }
    uint3 Load3(uint at) { return worldBytes.Load3(min(at, OFF_END - 12u)); }
    uint4 Load4(uint at) { return worldBytes.Load4(min(at, OFF_END - 16u)); }
    void Store(uint at, uint v) { worldBytes.Store(min(at, OFF_END - 4u), v); }
    void Store2(uint at, uint2 v) { worldBytes.Store2(min(at, OFF_END - 8u), v); }
    void Store3(uint at, uint3 v) { worldBytes.Store3(min(at, OFF_END - 12u), v); }
    void Store4(uint at, uint4 v) { worldBytes.Store4(min(at, OFF_END - 16u), v); }
    void InterlockedAdd(uint at, uint v) { worldBytes.InterlockedAdd(min(at, OFF_END - 4u), v); }
    void InterlockedAdd(uint at, uint v, out uint was) { worldBytes.InterlockedAdd(min(at, OFF_END - 4u), v, was); }
    void InterlockedOr(uint at, uint v) { worldBytes.InterlockedOr(min(at, OFF_END - 4u), v); }
    void InterlockedOr(uint at, uint v, out uint was) { worldBytes.InterlockedOr(min(at, OFF_END - 4u), v, was); }
    void InterlockedMin(uint at, uint v) { worldBytes.InterlockedMin(min(at, OFF_END - 4u), v); }
    void InterlockedMax(uint at, uint v, out uint was) { worldBytes.InterlockedMax(min(at, OFF_END - 4u), v, was); }
    void InterlockedCompareExchange(uint at, uint if_, uint v, out uint was) { worldBytes.InterlockedCompareExchange(min(at, OFF_END - 4u), if_, v, was); }
};
static World world;
