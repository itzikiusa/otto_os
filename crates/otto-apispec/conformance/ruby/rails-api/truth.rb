# Prints the route set of the application and of the engines mounted in it.
ENV['RAILS_ENV'] ||= 'production'
require_relative 'config/environment'

def forms(text)
  return [text] unless (m = text.match(/\(([^()]*)\)/))

  [*forms(m.pre_match + m.post_match), *forms(m.pre_match + m[1] + m.post_match)]
end

def show(set, prefix = '')
  set.routes.each do |route|
    next if route.internal

    inner = route.app.app
    spec = route.path.spec.to_s
    if inner.is_a?(Class) && inner < Rails::Engine
      show(inner.routes, prefix + spec)
      next
    end
    constraints = route.constraints
    host = constraints[:host] || (constraints[:subdomain] && "#{constraints[:subdomain]}.example.com")
    kind = !route.dispatcher? && !route.path.anchored ? 'implicit' : ''
    kind = 'implicit' if route.defaults[:controller].to_s.start_with?('rails/')
    verbs = route.verb.empty? ? ['ANY'] : route.verb.split('|')
    forms(spec.sub('(.:format)', '')).each do |form|
      path = prefix + form.gsub(/:(\w+)/, '{\1}').gsub(/\*(\w+)/, '{*\1}')
      path = path.chomp('/') if path.length > 1
      verbs.each { |verb| puts [verb, path, kind, host].join("\t") }
    end
  end
end

show(Rails.application.routes)
