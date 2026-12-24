require_relative 'boot'

require 'rails'
require 'active_model/railtie'
require 'action_controller/railtie'
require 'action_view/railtie'

Bundler.require(*Rails.groups)

require_relative '../engines/repairs/lib/repairs/engine'

module Boathouse
  class Application < Rails::Application
    config.load_defaults 8.1
    config.action_dispatch.cookies_serializer = :json
  end
end
