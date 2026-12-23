# Prints the routes of every Sinatra class behind config.ru.
require 'bundler/setup'
require 'rack'
require 'rack/builder'
require 'sinatra/base'

SEEN = []

def forms(text)
  # (/:x)? and :x? stand for a part that may be missing.
  if (m = text.match(/\(([^()]*)\)\?/))
    [*forms(m.pre_match + m.post_match), *forms(m.pre_match + m[1] + m.post_match)]
  elsif (m = text.match(/(:\w+|\/)\?/))
    [*forms(m.pre_match + m.post_match), *forms(m.pre_match + m[1] + m.post_match)]
  else
    [text]
  end
end

def show(klass, prefix)
  return if SEEN.include?([klass, prefix])

  SEEN << [klass, prefix]
  klass.middleware.each { |inner, *| show(inner, prefix) if inner.is_a?(Class) && inner < Sinatra::Base }
  table = Hash.new { |h, k| h[k] = [] }
  while klass < Sinatra::Base
    klass.routes.each { |verb, list| table[verb].concat(list) }
    klass = klass.superclass
  end
  gets = table['GET'].map { |pattern, *| pattern.to_s }
  table.each do |verb, list|
    list.each do |pattern, conditions, _|
      kind = verb == 'HEAD' && gets.include?(pattern.to_s) ? 'implicit' : ''
      if pattern.is_a?(Mustermann::Regular)
        # Plain text and groups inside one segment are an ordinary path; Sinatra matches the whole path.
        plain = pattern.to_s.gsub('\/', '/')
        if plain.match?(%r{\A(?:[\w/~-]|\((?:\\[dw]|\[[^\]\[/]+\])\+\)(?!\())+\z})
          plain = plain.gsub(/\(([^()]+)\)/, '{:\1}') if kind == 'implicit'
          puts [verb, prefix + plain, kind == '' ? 'groups' : kind, ''].join("\t")
        else
          puts [verb, prefix + pattern.to_s, kind == '' ? 'regex' : kind, ''].join("\t")
        end
        next
      end
      host = pattern.to_s == '/rates' ? 'partners.example' : ''
      forms(pattern.to_s).each do |form|
        path = form.gsub(/:(\w+)/, '{\1}').gsub('*', '{*}')
        path = '' if path == '/' && prefix != ''
        puts [verb, prefix + path, kind, host].join("\t")
      end
    end
  end
end

def walk(app, prefix = '')
  case app
  when Rack::URLMap
    app.instance_variable_get(:@mapping).each { |_, location, _, inner| walk(inner, prefix + location) }
  when Sinatra::Wrapper
    walk(app.instance_variable_get(:@instance), prefix)
  when Sinatra::Base
    show(app.class, prefix)
    walk(app.app, prefix) if app.app
  when Class
    show(app, prefix) if app < Sinatra::Base
  else
    inner = app.instance_variable_get(:@app)
    walk(inner, prefix) if inner
  end
end

walk(Rack::Builder.parse_file('config.ru'))
