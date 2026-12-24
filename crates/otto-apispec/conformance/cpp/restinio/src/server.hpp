#pragma once
#include <restinio/core.hpp>
#include <restinio/sync_chain/fixed_size.hpp>

struct traits_t : public restinio::default_single_thread_traits_t
{
    using request_handler_t = restinio::sync_chain::fixed_size_chain_t<2>;
};
