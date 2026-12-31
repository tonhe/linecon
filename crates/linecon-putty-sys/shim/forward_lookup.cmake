# Included by PuTTY's own project() call, through CMAKE_PROJECT_INCLUDE. It leaves the vendored
# sources as they are and renames a few calls in them, so that looking up a forward's host name,
# reading a key file and asking the SSH agent never hold up the engine thread, and the end of a
# connection is never missed. See forward_lookup.c, key_load.c, agent_query.c and lost_end.c.
# build.rs checks the objects.
if(CMAKE_VERSION VERSION_LESS 3.19)
  message(FATAL_ERROR "linecon needs CMake 3.19 or newer, this is ${CMAKE_VERSION}")
endif()

set(LINECON_SHIM_DIR "${CMAKE_CURRENT_LIST_DIR}")

function(linecon_rename_calls target source)
  set_property(SOURCE "${CMAKE_SOURCE_DIR}/${source}" TARGET_DIRECTORY ${target}
    APPEND PROPERTY COMPILE_DEFINITIONS ${ARGN})
endfunction()

function(linecon_forward_lookup)
  linecon_rename_calls(sshcommon ssh/portfwd.c
    name_lookup=linecon_pf_lookup new_connection=linecon_pf_connect)
  linecon_rename_calls(network proxy/proxy.c
    sk_namelookup=linecon_lookup_hook)
  linecon_rename_calls(sshclient ssh/ssh.c
    ssh2_userauth_new=linecon_userauth_new ssh1_login_new=linecon_login1_new
    ssh2_bpp_new=linecon_bpp_new ssh1_bpp_new=linecon_bpp1_new
    ssh_bpp_free=linecon_bpp_free)
  linecon_rename_calls(sshclient ssh/userauth2-client.c
    key_type=linecon_key_type ppk_loadpub_f=linecon_ppk_loadpub
    ppk_encrypted_f=linecon_ppk_encrypted ppk_load_f=linecon_ppk_load)
  linecon_rename_calls(sshcommon ssh/login1.c
    key_type=linecon_key_type rsa1_loadpub_f=linecon_rsa1_loadpub
    rsa1_encrypted_f=linecon_rsa1_encrypted rsa1_load_f=linecon_rsa1_load)
  foreach(login sshcommon:ssh/login1.c sshclient:ssh/userauth2-client.c)
    string(REPLACE ":" ";" login "${login}")
    linecon_rename_calls(${login}
      agent_query=linecon_agent_login_query agent_cancel_query=linecon_agent_cancel)
  endforeach()
  linecon_rename_calls(sshclient ssh/agentf.c
    agent_query=linecon_agent_forward_query agent_cancel_query=linecon_agent_cancel)
  if(WIN32)
    foreach(connection connection1-client connection2-client)
      linecon_rename_calls(sshclient ssh/${connection}.c
        agent_connect=linecon_agent_connect)
    endforeach()
    linecon_rename_calls(network windows/network.c
      win_strerror=linecon_win_error_text)
    linecon_rename_calls(network windows/named-pipe-client.c
      win_strerror=linecon_win_error_text)
  endif()
  # Plink is built to prove that PuTTY links, and has none of the shim.
  target_sources(plink PRIVATE "${LINECON_SHIM_DIR}/forward_lookup_plink.c")
endfunction()

# Once every target exists.
cmake_language(DEFER DIRECTORY "${CMAKE_SOURCE_DIR}" CALL linecon_forward_lookup)
