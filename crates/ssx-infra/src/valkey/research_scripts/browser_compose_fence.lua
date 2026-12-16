-- Prefix of the shared idempotent research create transaction. The raw inputs
-- were authenticated by the staged store, snapshot decoder, and source resolver.
local staged = redis.call('GET', KEYS[4])
local snapshot = redis.call('GET', KEYS[5])
if not staged or not snapshot then return {-3, ''} end
if staged ~= ARGV[8] or snapshot ~= ARGV[9] then return {-4, ''} end
local time = redis.call('TIME')
local now = tonumber(time[1]) + tonumber(time[2]) / 1000000
if now >= tonumber(ARGV[10]) or (ARGV[11] ~= '' and now > tonumber(ARGV[11])) then
    return {-3, ''}
end
if ARGV[12] == '0' then return {-4, ''} end
