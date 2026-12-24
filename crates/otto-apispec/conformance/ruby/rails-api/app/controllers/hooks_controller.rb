class HooksController < ApplicationController
  skip_before_action :authenticate

  def create
    head :accepted
  end
end
